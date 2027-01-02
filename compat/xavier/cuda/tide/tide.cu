// SPDX-License-Identifier: MIT
// Tide. A trefoil over a tidal inlet, one Volta thread per pixel.
// Compile for sm_72 with Clang's NVPTX backend. No device runtime.
#define DEVICE __attribute__((device, always_inline)) inline
struct V {
    float x, y, z;
};
DEVICE V operator+(V a, V b)
{
    return {a.x + b.x, a.y + b.y, a.z + b.z};
}
DEVICE V operator-(V a, V b)
{
    return {a.x - b.x, a.y - b.y, a.z - b.z};
}
DEVICE V operator*(V a, V b)
{
    return {a.x * b.x, a.y * b.y, a.z * b.z};
}
DEVICE V operator*(V a, float b)
{
    return {a.x * b, a.y * b, a.z * b};
}
DEVICE float dot(V a, V b)
{
    return a.x * b.x + a.y * b.y + a.z * b.z;
}
DEVICE float sq(float x)
{
    return x * x;
}
DEVICE float root(float x)
{
    return __nvvm_sqrt_rn_f(x);
}
DEVICE float sn(float a)
{
    return __nvvm_sin_approx_f(a);
}
DEVICE float cs(float a)
{
    return __nvvm_cos_approx_f(a);
}
DEVICE float sat(float x)
{
    return __builtin_fmaxf(0.f, __builtin_fminf(1.f, x));
}
DEVICE float frac(float x)
{
    return x - __builtin_floorf(x);
}
DEVICE float ab(float x)
{
    return __builtin_fabsf(x);
}
DEVICE float ramp(float low, float high, float x)
{
    float u = sat((x - low) / (high - low));
    return u * u * (3.f - 2.f * u);
}
DEVICE V unit(V v)
{
    return v * __nvvm_rsqrt_approx_f(dot(v, v) + 1.e-16f);
}
DEVICE V reflect(V ray, V n)
{
    return ray - n * (2.f * dot(ray, n));
}
DEVICE V mix(V a, V b, float t)
{
    return a + (b - a) * t;
}
DEVICE V rotate_x(V v, float a)
{
    float c = cs(a), s = sn(a);
    return {v.x, c * v.y - s * v.z, s * v.y + c * v.z};
}
DEVICE V rotate_y(V v, float a)
{
    float c = cs(a), s = sn(a);
    return {v.x * c + v.z * s, v.y, v.z * c - v.x * s};
}
DEVICE unsigned hash32(unsigned x)
{
    x ^= x >> 16;
    x *= 0x7feb352du;
    x ^= x >> 15;
    x *= 0x846ca68bu;
    return x ^ (x >> 16);
}
DEVICE float random01(unsigned x)
{
    return (hash32(x) >> 8) * (1.f / 16777216.f);
}
DEVICE float noise(float x)
{
    int i = (int)__builtin_floorf(x);
    float f = frac(x);
    f *= f * (3.f - 2.f * f);
    return random01((unsigned)i) * (1.f - f) + random01((unsigned)i + 1) * f;
}
DEVICE float ridge(float x)
{
    return (noise(x) + .48f * noise(x * 2.1f) + .26f * noise(x * 4.2f) + .14f * noise(x * 9.f) +
            .074f * noise(x * 22.f) + .048f * noise(x * 53.f));
}

// Warm western sun. The horizon also appears reflected on the knot.
DEVICE V sky(V d, V sun)
{
    float h = sat(d.y * 2.f);
    float r = dot(d - sun, d - sun);
    V c = mix({1.08f, .58f, .38f}, {.57f, .28f, .54f}, ramp(.01f, .38f, h));
    c = mix(c, {.065f, .09f, .24f}, ramp(.28f, 1.07f, h));
    float glow = 1.f / (1.f + 15.f * r);
    c = c + V{.61f, .34f, .05f} * glow + V{.52f, .36f, .16f} * (1.f / (1.f + 270.f * r));
    c = mix(c, {1.5f, 1.35f, 1.06f}, 1.f - ramp(.0027f, .00305f, r));
    return c;
}
DEVICE V coast(V d, V sun)
{
    V c = sky(d, sun);
    float n = d.x / (.25f + d.z);
    float distance = ab(n - .425f);
    float height = .024f + .142f * distance * distance / (1.f + .26f * distance);
    float mid = height * (.25f + ridge(n * 19.f)) + .02f;
    c = mix(c, {.56f, .30f, .46f}, 1.f - ramp(mid - .003f, mid, d.y));
    float h = height * (.12f + ridge(n * 10.f + 22.f)) * .64f;
    c = mix(c, {.265f, .193f, .36f}, 1.f - ramp(h - .003f, h, d.y));
    h = .005f + sq(distance) * .058f * ridge(n * 21.f - 9.f);
    c = mix(c, {.065f, .114f, .227f}, 1.f - ramp(h - .002f, h, d.y));
    return c;
}
// In a radial slice the two strands of a (2,3) torus knot lie opposite
// one another. Resolve their nearer center using cos(3a) and sin(3a),
// avoiding an angle discontinuity and a trig call at every march step.
DEVICE float knot(V p)
{
    float r = root(p.x * p.x + p.z * p.z + 1.e-12f);
    float c = p.x / r, s = p.z / r;
    float ca = c * (4.f * c * c - 3.f), sa = s * (3.f - 4.f * s * s);
    float a = r - .99f, b = p.y;
    float axis2 = .5f * (a * a + b * b + (a * a - b * b) * ca + 2.f * a * b * sa);
    float dist2 = a * a + b * b + .16f - .80f * root(__builtin_fmaxf(0.f, axis2));
    return root(__builtin_fmaxf(dist2, 0.f)) - .228f;
}
DEVICE V normal(V p)
{
    const float d = .0013f;
    V a = {d, d, d}, b = {-d, -d, d}, c = {-d, d, -d}, e = {d, -d, -d};
    return unit(a * knot(p + a) + b * knot(p + b) + c * knot(p + c) + e * knot(p + e));
}
// The outer rotation is in camera space so the trefoil tracks the drag
// even as the original animation changes its tilt. Use the same transform
// on the reflected rays and the inverse one on surface normals.
struct Fixed {
    float scale;
    DEVICE V orient(V v) const { return v; }
    DEVICE V restore(V v) const { return v; }
};
struct View {
    float yaw, pitch, scale;
    DEVICE V orient(V v) const { return rotate_y(rotate_x(v, pitch), yaw); }
    DEVICE V restore(V v) const { return rotate_x(rotate_y(v, -yaw), -pitch); }
};
template <class Camera>
DEVICE V local(V p, float t, Camera view)
{
    p = view.orient(p);
    return rotate_y(rotate_x(rotate_y(p, .48f * sn(t)), 1.05f + .36f * cs(t)), t);
}
template <class Camera>
DEVICE V world(V p, float t, Camera view)
{
    V n = rotate_y(rotate_x(rotate_y(p, -t), -1.05f - .36f * cs(t)), -.48f * sn(t));
    return view.restore(n);
}
template <class Camera>
DEVICE V alloy(V p, V d, V sun, float t, Camera view)
{
    V n = normal(p), nw = world(n, t, view), reflected = reflect(d, nw);
    float rim = 1.f - sat(-dot(nw, d));
    float occ = sat(.32f + 1.4f * knot(p + n * .43f) + .48f * knot(p + n * .72f));
    float light = sat(dot(nw, sun));
    float glint = sat(dot(reflected, sun));
    V band = mix({.032f, .052f, .12f}, {.27f, .71f, .74f}, sat(.45f + .49f * nw.y));
    V env = sky(reflected, sun);
    env = mix({.021f, .045f, .123f}, env, ramp(-.16f, .033f, reflected.y));
    float line = ab(reflected.y + .18f);
    env = env + V{.2f, .83f, .98f} * (1.f - ramp(.013f, .044f, line));
    env = env + V{.42f, .69f, .87f} * (.50f + .5f * sn(reflected.x * 9.f)) *
                    ramp(.52f, .59f, reflected.y) * (1.f - ramp(.70f, .82f, reflected.y));
    V c = band * .42f + env * V{.66f, .85f, .99f} * (.69f + .46f * rim);
    c = c + V{.72f, .44f, .19f} * (sq(light) * .77f + sq(sq(sq(sq(glint)))));
    c = c * occ + V{.26f, .8f, 1.f} * sq(sq(rim)) * .8f;
    return c;
}
template <class Camera>
DEVICE V water(V ray, V sun, float t, Camera view)
{
    float h = -ray.y;
    float z = 1.f / (h + .006f);
    float x = ray.x * z;
    float wave =
        sn(18.f * z + 1.7f * sn(4.f * x + t) + t) + .45f * cs(54.f * z + sn(x * 16.f) - 2.f * t);
    float spray = noise(103.f * z + sn(6.f * x + 2.f * t)) - .5f;
    float r = ab(ray.x - sun.x + .032f * wave + .15f * spray);
    float highlight = sat(1.f - 4.f * r) * (1.f - ramp(.06f, .5f, h));
    V c = mix({.50f, .32f, .53f}, {.012f, .047f, .144f}, ramp(0.f, .46f, h));
    c = c + V{.084f, .098f, .156f} * (.46f * wave + spray);
    c = c + V{1.f, .56f, .25f} * highlight * (.26f + .75f * ramp(.21f, .62f, .28f * wave + spray));
    float under = sq(ray.x - .034f * wave - .074f * spray);
    c = c + V{.0f, .32f, .38f} *
                (sat(.5f + .36f * wave + spray) * sat(1.f - 12.f * under) * ramp(.09f, .27f, h));
    // A short second march from the mirrored eye picks up the reflection.
    if (h > .13f && ab(ray.x) < .44f) {
        V eye = local({.14f, -2.74f - .072f * sn(2.f * t), -5.02f}, t, view);
        V bounce = unit({ray.x + .023f * wave + .052f * spray, h + .051f * wave + .13f * spray, ray.z});
        V dir = local(bounce, t, view);
        float center = -dot(eye, dir);
        float span = center * center - dot(eye, eye) + 1.68f * 1.68f;
        if (span > 0.f) {
            float distance = center - root(span);
            for (unsigned i = 0; i < 38 && distance < center + root(span); ++i) {
                V p = eye + dir * distance;
                float sd = knot(p);
                if (sd < .008f) {
                    V mirror = alloy(p, bounce, sun, t, view);
                    c = mix(c, mirror, .51f * ramp(.13f, .22f, h));
                    break;
                }
                distance += .72f * sd;
            }
        }
    }
    return c;
}

// Five columns per letter for a small signature visible in HDMI captures.
DEVICE bool signature(unsigned x, unsigned y)
{
    if (x < 37 || x >= 37 + 13 * 15 || y < 34 || y >= 48)
        return false;
    unsigned col = (x - 37) % 15 / 2;
    if (col >= 5)
        return false;
    unsigned row = (y - 34) / 2;
    // Each hexadecimal byte holds one row. KERUBA / CUDA.
    unsigned long long glyph = 0;
    switch ((x - 37) / 15) {
    case 0:
        glyph = 0x11121418141211ull;
        break;
    case 1:
        glyph = 0x1f10101e10101full;
        break;
    case 2:
        glyph = 0x1e11111e141211ull;
        break;
    case 3:
    case 10:
        glyph = 0x1111111111110eull;
        break;
    case 4:
        glyph = 0x1e11111e11111eull;
        break;
    case 5:
    case 12:
        glyph = 0x0e11111f111111ull;
        break;
    case 7:
        glyph = 0x01020204080810ull;
        break;
    case 9:
        glyph = 0x0f10101010100full;
        break;
    case 11:
        glyph = 0x1c12111111121cull;
        break;
    }
    return (glyph >> ((6 - row) * 8 + 4 - col)) & 1;
}

DEVICE unsigned quantize(float x)
{
    return (unsigned)(255.f * sat(x) + .5f);
}
template <class Camera>
DEVICE unsigned pixel(unsigned x, unsigned y, unsigned phase, Camera view)
{
    float t = phase * (6.28318530718f / 120.f);
    float sx = ((float)x - 479.5f) / 270.f, sy = (269.5f - (float)y) / 270.f;
    V sun = unit({.584f, .144f, 1.f}), d = unit({sx * view.scale, sy * view.scale + .255f, 2.12f});
    V o = local({.14f, -.94f - .072f * sn(2.f * t), -5.02f}, t, view);
    V l = local(d, t, view);
    float mid = -dot(o, l);
    float half2 = mid * mid - dot(o, o) + 1.68f * 1.68f;
    V color = {0.f, 0.f, 0.f};
    bool hit = false;
    if (half2 > 0.f) {
        float a = mid - root(half2), limit = mid + root(half2);
        for (unsigned i = 0; i < 96 && a < limit; ++i) {
            V p = o + l * a;
            float step = knot(p);
            if (step < .0017f) {
                color = alloy(p, d, sun, t, view);
                hit = true;
                break;
            }
            a += .65f * step;
        }
    }
    if (!hit)
        color = (d.y < 0.f) ? water(d, sun, t, view) : coast(d, sun);
    color = color * (1.f - .054f * (sx * sx + sy * sy));
    if (signature(x, y))
        color = x >= 165 ? V{.37f, 1.f, .90f} : V{1.f, .976f, .935f};
    return 0xff000000u | quantize(color.x) | (quantize(color.y) << 8) | (quantize(color.z) << 16);
}

extern "C" __attribute__((global)) void tide(unsigned *rgba, unsigned phase)
{
    unsigned x =
        __nvvm_read_ptx_sreg_ctaid_x() * __nvvm_read_ptx_sreg_ntid_x() + __nvvm_read_ptx_sreg_tid_x();
    unsigned y =
        __nvvm_read_ptx_sreg_ctaid_y() * __nvvm_read_ptx_sreg_ntid_y() + __nvvm_read_ptx_sreg_tid_y();
    if (x < 960 && y < 540)
        rgba[y * 960 + x] = pixel(x, y, phase, Fixed{1.f});
}

// Kept separate so a two-argument launch of tide always renders the
// original 120-phase loop, regardless of interactive state.
extern "C" __attribute__((global)) void tide_interactive(unsigned *rgba, unsigned phase,
                                                        int yaw, int pitch, int zoom, int state)
{
    unsigned x =
        __nvvm_read_ptx_sreg_ctaid_x() * __nvvm_read_ptx_sreg_ntid_x() + __nvvm_read_ptx_sreg_tid_x();
    unsigned y =
        __nvvm_read_ptx_sreg_ctaid_y() * __nvvm_read_ptx_sreg_ntid_y() + __nvvm_read_ptx_sreg_tid_y();
    if (x >= 960 || y >= 540) return;
    View view = {yaw * .001f, pitch * .001f, 100.f / zoom};
    unsigned color = pixel(x, y, phase, view);
    // The pause mark is mint at rest and amber during a drag.
    if (state && y >= 34 && y < 48 && ((x >= 909 && x < 914) || (x >= 918 && x < 923)))
        color = state == 1 ? 0xffe6ff5eu : 0xff75beffu;
    rgba[y * 960 + x] = color;
}
