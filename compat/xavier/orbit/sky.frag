#version 450
layout(location = 0) in vec2 uv;
layout(location = 0) out vec4 result;

float hash(vec2 p)
{
    vec3 q = fract(vec3(p.xyx) * vec3(0.1031, 0.1030, 0.0973));
    q += dot(q, q.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}

float noise(vec2 p)
{
    vec2 cell = floor(p);
    vec2 f = fract(p);
    f = f * f * (3.0 - 2.0 * f);
    return mix(mix(hash(cell), hash(cell + vec2(1, 0)), f.x),
               mix(hash(cell + vec2(0, 1)), hash(cell + 1.0), f.x), f.y);
}

float glint(vec2 p, float radius)
{
    vec2 d = abs(p);
    float center = exp(-dot(d, d) / 0.85);
    float rays = exp(-(d.x * 2.4 + d.y / radius)) +
                 exp(-(d.y * 2.4 + d.x / radius));
    return center + 0.18 * rays;
}

void main()
{
    float y = uv.y;
    float drift = y + 0.043 * (uv.x - 0.43);
    vec3 sky = mix(vec3(0.038, 0.065, 0.158), vec3(0.20, 0.20, 0.38),
                   smoothstep(-0.03, 0.35, drift));
    sky = mix(sky, vec3(0.55, 0.32, 0.46), smoothstep(0.19, 0.57, drift));
    sky = mix(sky, vec3(0.86, 0.47, 0.46), smoothstep(0.39, 0.70, drift) * 0.74);

    vec2 from_sun = (uv - vec2(0.261, 0.427)) * vec2(1.777778, 1.0);
    float r = length(from_sun);
    float glow = exp(-r * 5.8);
    float halo = exp(-r * 15.0);
    sky += vec3(0.29, 0.123, 0.063) * glow;
    sky += vec3(0.28, 0.16, 0.064) * halo;
    float lip = exp(-abs(r - 0.124) * 77.0) * 0.020;
    sky += vec3(1.0, 0.67, 0.45) * lip;

    float clouds = noise(vec2(uv.x * 7.6 - y * 2.4, y * 129.0));
    clouds = smoothstep(0.57, 0.92, clouds) * smoothstep(0.26, 0.44, y)
             * (1.0 - smoothstep(0.49, 0.68, y));
    sky = mix(sky, vec3(0.94, 0.50, 0.46), clouds * (0.19 + glow * 0.61));

    vec2 pixel = uv * vec2(960.0, 540.0);
    vec2 tile = floor(pixel / 34.0);
    float seed = hash(tile + 21.0);
    vec2 jitter = vec2(hash(tile + 5.0), hash(tile + 9.0));
    vec2 d = mod(pixel, 34.0) - (5.0 + jitter * 24.0);
    float star = 1.0 - smoothstep(0.14, 1.45, length(d));
    float dark = 1.0 - smoothstep(0.15, 0.36, y);
    if (seed > 0.801)
        sky += mix(vec3(0.29, 0.44, 0.55), vec3(0.58, 0.42, 0.41), jitter.x)
               * star * dark * (0.53 + 0.47 * jitter.y);
    sky += vec3(0.60, 0.72, 0.74) * glint(pixel - vec2(143.0, 91.0), 3.0) * 0.68;
    sky += vec3(0.57, 0.63, 0.82) * glint(pixel - vec2(803.0, 67.0), 4.4) * 0.83;
    sky += vec3(0.62, 0.52, 0.58) * glint(pixel - vec2(378.0, 71.0), 2.0) * 0.53;

    float sun = 1.0 - smoothstep(0.076, 0.0793, r);
    vec3 disc = mix(vec3(1.0, 0.61, 0.37), vec3(1.0, 0.93, 0.68),
                   clamp(0.55 - from_sun.y * 8.0, 0.0, 1.0));
    sky = mix(sky, disc, sun);
    float vignette = dot(uv - vec2(0.48, 0.44), uv - vec2(0.48, 0.44));
    sky *= 1.0 - 0.24 * vignette;
    sky += (hash(floor(pixel)) - 0.5) / 185.0;
    result = vec4(clamp(sky, 0.0, 1.0), 1.0);
}
