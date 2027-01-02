#include "orbit.h"
#include "scene.h"

#include <math.h>
#include <stddef.h>
#include <string.h>

#define COUNT(a) (sizeof(a) / sizeof((a)[0]))

struct v3 { float x, y, z; };
struct pigment { float r, g, b, emission; };

static const float tau = 6.28318530718f;
static const float aspect = (float)ORBIT_WIDTH / ORBIT_HEIGHT;
static const struct pigment indigo = {0.080f, 0.124f, 0.230f, 0};
static const struct pigment carbon = {0.135f, 0.179f, 0.245f, 0};
static const struct pigment titanium = {0.726f, 0.768f, 0.755f, 0};
static const struct pigment ceramic = {0.872f, 0.799f, 0.651f, 0};
static const struct pigment amber = {0.953f, 0.583f, 0.230f, 0};
static const struct pigment gold = {0.924f, 0.393f, 0.142f, 0};
static const struct pigment vermilion = {0.862f, 0.254f, 0.216f, 0};
static const struct pigment mint = {0.457f, 0.935f, 0.857f, 0.66f};
static const struct pigment orange_light = {0.996f, 0.426f, 0.262f, 0.74f};

static struct v3 add(struct v3 a, struct v3 b)
{
    return (struct v3){a.x + b.x, a.y + b.y, a.z + b.z};
}

static struct v3 sub(struct v3 a, struct v3 b)
{
    return (struct v3){a.x - b.x, a.y - b.y, a.z - b.z};
}

static struct v3 scale(struct v3 a, float s)
{
    return (struct v3){a.x * s, a.y * s, a.z * s};
}

static struct v3 cross(struct v3 a, struct v3 b)
{
    return (struct v3){a.y * b.z - a.z * b.y, a.z * b.x - a.x * b.z,
                       a.x * b.y - a.y * b.x};
}

static struct v3 normal(struct v3 a)
{
    float length = sqrtf(a.x * a.x + a.y * a.y + a.z * a.z);
    if (length < 1e-7f) return (struct v3){0, 0, 1};
    return scale(a, 1.0f / length);
}

static float mix(float a, float b, float f)
{
    return a + (b - a) * f;
}

static struct pigment shade(struct pigment p, float factor)
{
    return (struct pigment){p.r * factor, p.g * factor, p.b * factor, p.emission};
}

static float noise(unsigned seed)
{
    uint32_t n = (uint32_t)seed * UINT32_C(747796405) + UINT32_C(2891336453);
    n = ((n >> ((n >> 28) + 4)) ^ n) * UINT32_C(277803737);
    return (float)((n >> 22) ^ n) * (1.0f / 4294967296.0f);
}

static void polygon(struct scene *s, const struct v3 *p, unsigned count,
                    const struct pigment *colors)
{
    const uint32_t needed = (count - 2) * 3;
    if (s->vertex_count + count > SCENE_VERTICES || s->index_count + needed > SCENE_INDICES) {
        s->overflow = true;
        return;
    }
    const uint16_t first = (uint16_t)s->vertex_count;
    struct v3 n = normal(cross(sub(p[1], p[0]), sub(p[2], p[0])));
    for (unsigned i = 0; i < count; i++) {
        struct pigment c = colors[i];
        s->vertices[s->vertex_count++] = (struct vertex){
            {p[i].x, p[i].y, p[i].z}, {n.x, n.y, n.z}, {c.r, c.g, c.b, c.emission}
        };
    }
    for (unsigned i = 1; i + 1 < count; i++) {
        s->indices[s->index_count++] = first;
        s->indices[s->index_count++] = (uint16_t)(first + i);
        s->indices[s->index_count++] = (uint16_t)(first + i + 1);
    }
}

static void triangle(struct scene *s, struct v3 a, struct v3 b, struct v3 c, struct pigment p)
{
    polygon(s, (struct v3[]){a, b, c}, 3, (struct pigment[]){p, p, p});
}

static void quad(struct scene *s, struct v3 a, struct v3 b, struct v3 c, struct v3 d,
                 struct pigment p)
{
    polygon(s, (struct v3[]){a, b, c, d}, 4, (struct pigment[]){p, p, p, p});
}

static void box(struct scene *s, struct v3 lo, struct v3 hi, struct pigment color)
{
    struct v3 p[] = {{lo.x, lo.y, lo.z}, {hi.x, lo.y, lo.z}, {hi.x, hi.y, lo.z}, {lo.x, hi.y, lo.z},
                     {lo.x, lo.y, hi.z}, {hi.x, lo.y, hi.z}, {hi.x, hi.y, hi.z}, {lo.x, hi.y, hi.z}};
    quad(s, p[4], p[5], p[6], p[7], color);
    quad(s, p[1], p[0], p[3], p[2], color);
    quad(s, p[7], p[6], p[2], p[3], color);
    quad(s, p[0], p[1], p[5], p[4], color);
    quad(s, p[5], p[1], p[2], p[6], color);
    quad(s, p[0], p[4], p[7], p[3], color);
}

static void strut(struct scene *s, struct v3 start, struct v3 end, float radius,
                  struct pigment color)
{
    struct v3 axis = normal(sub(end, start));
    struct v3 ref = fabsf(axis.y) < 0.9f ? (struct v3){0, 1, 0} : (struct v3){1, 0, 0};
    struct v3 across = scale(normal(cross(ref, axis)), radius);
    struct v3 up = scale(cross(axis, normal(across)), radius);
    struct v3 corner[] = {add(across, up), sub(up, across), scale(add(across, up), -1), sub(across, up)};
    for (unsigned i = 0; i < COUNT(corner); i++) {
        unsigned j = (i + 1) % COUNT(corner);
        quad(s, add(start, corner[i]), add(start, corner[j]), add(end, corner[j]), add(end, corner[i]), color);
    }
    quad(s, add(start, corner[3]), add(start, corner[2]), add(start, corner[1]), add(start, corner[0]), color);
    quad(s, add(end, corner[0]), add(end, corner[1]), add(end, corner[2]), add(end, corner[3]), color);
}

/* The hand-drawn silhouettes form five front faces with staggered crests,
 * variable slope widths and depth. The lowest pass leaves the sun exposed. */
static const float ridges[][23] = {
    { .16f,.11f,.23f,.16f,.25f,.30f,.18f,.12f,.17f,.10f,.20f,.33f,.23f,.24f,.31f,.15f,.17f,.21f,.38f,.26f,.28f,.18f,.24f },
    { .02f,.16f,.12f,.21f,.10f,.16f,.08f,.00f,.04f,-.03f,.10f,.19f,.13f,.05f,.18f,.25f,.17f,.05f,.19f,.30f,.25f,.16f,.18f },
    { .09f,.06f,-.04f,-.03f,-.16f,-.08f,-.14f,-.19f,-.13f,-.10f,-.17f,-.09f,.01f,.08f,.03f,-.07f,-.09f,.01f,-.07f,.08f,.11f,.19f,.16f },
    {-.05f,-.10f,-.14f,-.29f,-.25f,-.30f,-.32f,-.23f,-.26f,-.35f,-.29f,-.39f,-.40f,-.36f,-.22f,-.15f,-.26f,-.18f,-.13f,-.20f,-.15f,-.09f,-.17f },
    {-.28f,-.31f,-.23f,-.36f,-.39f,-.45f,-.56f,-.54f,-.68f,-.62f,-.73f,-.67f,-.55f,-.62f,-.57f,-.49f,-.43f,-.49f,-.37f,-.39f,-.25f,-.31f,-.20f },
};

static const struct pigment terrain_palette[] = {
    {0.326f, 0.328f, 0.493f, 0}, {0.254f, 0.269f, 0.429f, 0},
    {0.172f, 0.226f, 0.373f, 0}, {0.109f, 0.170f, 0.292f, 0},
    {0.067f, 0.112f, 0.207f, 0},
};

static struct pigment rock_color(unsigned layer, unsigned seed, struct v3 p, float facet)
{
    const float sun_gap = fabsf(p.x + 0.851f);
    const float glow = fmaxf(0.0f, 1.0f - sun_gap / 2.05f) * (1.0f - 0.15f * layer);
    const float foot = fminf(1.0f, fmaxf(0.0f, 0.77f + p.y * 0.39f));
    struct pigment c = shade(terrain_palette[layer], facet * foot + noise(seed) * 0.063f);
    c.r += glow * (0.17f - 0.028f * layer) * foot;
    c.g += glow * 0.047f * foot;
    c.b += glow * 0.011f * foot;
    return c;
}

static void rock_face(struct scene *s, unsigned layer, unsigned key, float factor,
                      struct v3 a, struct v3 b, struct v3 c)
{
    polygon(s, (struct v3[]){a, b, c}, 3,
            (struct pigment[]){rock_color(layer, key, a, factor), rock_color(layer, key, b, factor),
                               rock_color(layer, key, c, factor)});
}

static void mountains(struct scene *s)
{
    enum { POINTS = COUNT(ridges[0]) };
    for (unsigned layer = 0; layer < COUNT(ridges); layer++) {
        struct v3 crest[POINTS], slope[POINTS], foot[POINTS];
        for (unsigned i = 0; i < POINTS; i++) {
            const unsigned key = 130u * layer + i;
            const float x = mix(-aspect * 1.13f, aspect * 1.13f, (float)i / (POINTS - 1));
            const float n = noise(key);
            const float z = 0.905f - 0.079f * layer;
            crest[i] = (struct v3){x + (n - 0.5f) * 0.094f, ridges[layer][i], z};
            slope[i] = (struct v3){x + (noise(key + 17) - 0.5f) * 0.14f,
                fmaxf(-0.92f, ridges[layer][i] - 0.21f - 0.22f * n), z - 0.02f};
            foot[i] = (struct v3){x + (n - 0.5f) * 0.16f, -1.08f, z - 0.038f};
        }
        for (unsigned i = 0; i + 1 < POINTS; i++) {
            unsigned key = 709u * layer + i * 4;
            const float top_a = 0.94f + 0.22f * noise(key + 31);
            const float top_b = 0.76f + 0.15f * noise(key + 37);
            const float low_a = 0.82f + 0.11f * noise(key + 43);
            const float low_b = 0.70f + 0.11f * noise(key + 51);
            if (i % 3 == 0) {
                rock_face(s, layer, key,     top_a, crest[i], crest[i+1], slope[i]);
                rock_face(s, layer, key + 1, top_b, crest[i+1], slope[i+1], slope[i]);
                rock_face(s, layer, key + 2, low_a, slope[i], slope[i+1], foot[i]);
                rock_face(s, layer, key + 3, low_b, slope[i+1], foot[i+1], foot[i]);
            } else {
                rock_face(s, layer, key,     top_a, crest[i], crest[i+1], slope[i+1]);
                rock_face(s, layer, key + 1, top_b, crest[i], slope[i+1], slope[i]);
                rock_face(s, layer, key + 2, low_a, slope[i], slope[i+1], foot[i+1]);
                rock_face(s, layer, key + 3, low_b, slope[i], foot[i+1], foot[i]);
            }
        }
    }
}

static struct v3 ring(struct v3 center, float r, float ratio, unsigned i, unsigned sides)
{
    float a = tau * ((float)i + 0.5f) / sides;
    return add(center, (struct v3){cosf(a) * r, sinf(a) * r * ratio, 0});
}

static void sleeve(struct scene *s, struct v3 from, struct v3 to, float from_r,
                   float to_r, float ratio, unsigned sides, struct pigment even, struct pigment odd)
{
    for (unsigned i = 0; i < sides; i++) {
        unsigned j = (i + 1) % sides;
        quad(s, ring(from, from_r, ratio, i, sides), ring(from, from_r, ratio, j, sides),
             ring(to, to_r, ratio, j, sides), ring(to, to_r, ratio, i, sides), i % 2 ? odd : even);
    }
}

static void disc(struct scene *s, struct v3 center, float r, float ratio, unsigned sides,
                 struct pigment color)
{
    for (unsigned i = 0; i < sides; i++) {
        struct pigment c = shade(color, 0.86f + 0.14f * noise(i + 52));
        triangle(s, center, ring(center, r, ratio, i, sides),
                 ring(center, r, ratio, (i + 1) % sides, sides), c);
    }
}

static void body(struct scene *s)
{
    const struct v3 back = {0, 0, -0.67f}, aft = {0, 0, -0.53f};
    const struct v3 fore = {0, 0, 0.43f}, front = {0, 0, 0.59f};
    sleeve(s, back, aft, 0.53f, 0.69f, 0.83f, 8, carbon, amber);
    sleeve(s, aft, fore, 0.69f, 0.69f, 0.83f, 8, gold, ceramic);
    sleeve(s, fore, front, 0.69f, 0.52f, 0.83f, 8, titanium, ceramic);
    disc(s, front, 0.52f, 0.83f, 8, ceramic);
    struct v3 rear_view = {0, 0, -0.676f};
    disc(s, rear_view, 0.52f, 0.83f, 8, carbon);
    sleeve(s, (struct v3){0, 0, -0.61f}, (struct v3){0, 0, -0.57f},
           0.65f, 0.68f, 0.83f, 8, vermilion, amber);
    sleeve(s, (struct v3){0, 0, 0.38f}, (struct v3){0, 0, 0.43f},
           0.698f, 0.698f, 0.83f, 8, indigo, carbon);

    const struct v3 optic = {0.115f, 0.030f, 0.601f};
    const struct v3 bevel = add(optic, (struct v3){0, 0, 0.095f});
    const struct v3 lip = add(optic, (struct v3){0, 0, 0.176f});
    sleeve(s, optic, bevel, 0.381f, 0.350f, 1.0f, 12, indigo, carbon);
    sleeve(s, bevel, lip, 0.351f, 0.306f, 1.0f, 12, titanium, ceramic);
    sleeve(s, lip, add(lip, (struct v3){0, 0, 0.006f}), 0.306f, 0.263f, 1.0f, 12, amber, vermilion);
    sleeve(s, add(lip, (struct v3){0, 0, 0.005f}), add(bevel, (struct v3){0, 0, 0.054f}),
           0.263f, 0.224f, 1.0f, 12, carbon, indigo);
    struct v3 glass = add(bevel, (struct v3){0, 0, 0.056f});
    disc(s, glass, 0.223f, 1.0f, 12, (struct pigment){0.107f, 0.435f, 0.501f, 0.42f});
    disc(s, add(glass, (struct v3){-0.065f, 0.072f, 0.004f}), 0.077f, 0.75f, 8, mint);
    disc(s, add(glass, (struct v3){0.081f, -0.050f, 0.006f}), 0.039f, 1.0f, 8,
         (struct pigment){0.344f, 0.670f, 0.759f, 0.68f});

    for (unsigned i = 0; i < 4; i++) {
        float y = -0.30f + i * 0.049f;
        box(s, (struct v3){-0.420f, y, 0.590f}, (struct v3){-0.255f, y + 0.020f, 0.618f}, carbon);
    }
    box(s, (struct v3){-0.351f, 0.11f, 0.591f}, (struct v3){-0.237f, 0.191f, 0.630f}, indigo);
    box(s, (struct v3){-0.337f, 0.122f, 0.631f}, (struct v3){-0.253f, 0.174f, 0.637f}, orange_light);
    box(s, (struct v3){-0.24f, -0.627f, -0.33f}, (struct v3){0.25f, -0.47f, 0.281f}, carbon);
    box(s, (struct v3){-0.276f, -0.646f, -0.18f}, (struct v3){0.285f, -0.568f, 0.158f}, vermilion);
    box(s, (struct v3){-0.196f, -0.657f, 0.112f}, (struct v3){0.207f, -0.617f, 0.194f}, amber);
}

static void wings(struct scene *s)
{
    const struct pigment panel[] = {
        {0.103f, 0.388f, 0.527f, 0.10f}, {0.079f, 0.305f, 0.460f, 0.12f},
        {0.146f, 0.500f, 0.603f, 0.14f}, {0.123f, 0.407f, 0.518f, 0.12f},
        {0.120f, 0.269f, 0.457f, 0.06f}, {0.166f, 0.452f, 0.541f, 0.10f},
    };
    for (int side = -1; side <= 1; side += 2) {
        const float sign = (float)side;
        strut(s, (struct v3){sign * 0.51f, 0.065f, -0.18f}, (struct v3){sign * 1.09f, 0.065f, -0.18f}, 0.066f, amber);
        strut(s, (struct v3){sign * 0.55f, -0.046f, 0.18f}, (struct v3){sign * 1.07f, -0.035f, -0.14f}, 0.036f, titanium);
        for (unsigned bank = 0; bank < 2; bank++) {
            const float zlo = -0.57f + 0.07f * bank;
            const float zhi = 0.51f - 0.05f * bank;
            const float x0 = (1.06f + bank * 1.04f) * sign;
            const float x1 = (2.05f + bank * 1.04f) * sign;
            const float lo = fminf(x0, x1), hi = fmaxf(x0, x1);
            box(s, (struct v3){lo, -0.052f, zlo}, (struct v3){hi, 0.055f, zhi}, indigo);
            box(s, (struct v3){lo + 0.023f, 0.057f, zlo + 0.021f},
                   (struct v3){hi - 0.023f, 0.061f, zlo + 0.044f}, titanium);
            box(s, (struct v3){lo + 0.023f, 0.057f, zhi - 0.044f},
                   (struct v3){hi - 0.023f, 0.061f, zhi - 0.021f}, amber);
            for (unsigned col = 0; col < 4; col++) {
                for (unsigned row = 0; row < 4; row++) {
                    float x = mix(lo + 0.043f, hi - 0.030f, col / 4.0f);
                    float nx = mix(lo + 0.043f, hi - 0.030f, (col + 1) / 4.0f) - 0.030f;
                    float z = mix(zlo + 0.049f, zhi - 0.024f, row / 4.0f);
                    float nz = mix(zlo + 0.049f, zhi - 0.024f, (row + 1) / 4.0f) - 0.030f;
                    struct pigment p = panel[(col * 3 + row * 5 + bank + (side > 0)) % COUNT(panel)];
                    struct v3 a = {x, 0.066f, nz}, b = {nx, 0.066f, nz};
                    struct v3 c = {nx, 0.066f, z}, d = {x, 0.066f, z};
                    triangle(s, a, b, d, p);
                    triangle(s, d, b, c, shade(p, 0.85f));
                    quad(s, (struct v3){x,-0.053f,z}, (struct v3){nx,-0.053f,z},
                            (struct v3){nx,-0.053f,nz}, (struct v3){x,-0.053f,nz}, shade(p, 0.66f));
                }
            }
        }
        strut(s, (struct v3){sign * 1.97f, 0, -0.15f}, (struct v3){sign * 2.14f, 0, -0.15f},
              0.057f, vermilion);
        strut(s, (struct v3){sign * 2.99f, 0.051f, 0.46f}, (struct v3){sign * 3.09f, 0.051f, 0.46f},
              0.044f, side == 1 ? mint : orange_light);
    }
}

static struct v3 dish_point(struct v3 base, struct v3 right, struct v3 up,
                            struct v3 axis, unsigned i, float radius, float depth)
{
    float a = tau * i / 14.0f;
    return add(add(base, scale(axis, depth)),
               add(scale(right, cosf(a) * radius), scale(up, sinf(a) * radius)));
}

static void antenna(struct scene *s)
{
    struct v3 mount = {-0.36f, 0.43f, 0.11f}, hub = {-0.47f, 0.90f, 0.23f};
    struct v3 right = normal((struct v3){0.955f, -0.04f, -0.27f});
    struct v3 up = normal((struct v3){0.12f, 0.95f, 0.29f});
    struct v3 axis = normal(cross(right, up));
    up = cross(axis, right);
    strut(s, mount, hub, 0.069f, titanium);
    strut(s, (struct v3){-0.10f, 0.50f, 0.17f}, hub, 0.022f, carbon);
    for (unsigned i = 0; i < 14; i++) {
        unsigned j = (i + 1) % 14;
        struct v3 a = dish_point(hub, right, up, axis, i, 0.435f, 0.191f);
        struct v3 b = dish_point(hub, right, up, axis, j, 0.435f, 0.191f);
        struct v3 c = dish_point(hub, right, up, axis, i, 0.444f, 0.150f);
        struct v3 d = dish_point(hub, right, up, axis, j, 0.444f, 0.150f);
        struct v3 inner_a = dish_point(hub, right, up, axis, i, 0.210f, 0.050f);
        struct v3 inner_b = dish_point(hub, right, up, axis, j, 0.210f, 0.050f);
        quad(s, inner_a, a, b, inner_b, shade(i % 3 == 0 ? titanium : ceramic, 0.86f + noise(i + 31) * 0.15f));
        triangle(s, hub, inner_a, inner_b, shade(titanium, 0.78f + noise(i + 12) * 0.14f));
        quad(s, c, d, b, a, amber);
        triangle(s, add(hub, scale(axis, -0.038f)), d, c, i % 2 ? gold : carbon);
    }
    struct v3 feed = add(hub, scale(axis, 0.365f));
    for (unsigned i = 1; i < 14; i += 5) {
        strut(s, dish_point(hub, right, up, axis, i, 0.405f, 0.177f), feed, 0.014f, carbon);
    }
    strut(s, add(feed, scale(axis, -0.055f)), add(feed, scale(axis, 0.072f)), 0.040f, vermilion);
    strut(s, add(feed, scale(axis, 0.067f)), add(feed, scale(axis, 0.116f)), 0.020f, orange_light);

    struct v3 mast = {0.45f, 0.39f, -0.35f}, end = {0.87f, 1.17f, -0.41f};
    strut(s, mast, end, 0.020f, titanium);
    strut(s, (struct v3){0.73f, 1.05f, -0.55f}, (struct v3){1.02f, 1.17f, -0.23f}, 0.016f, amber);
    strut(s, end, (struct v3){0.915f, 1.245f, -0.425f}, 0.028f, mint);
}

bool scene_build(struct scene *scene)
{
    scene->vertex_count = 0;
    scene->index_count = 0;
    scene->overflow = false;
    mountains(scene);
    scene->terrain_indices = scene->index_count;
    body(scene);
    wings(scene);
    antenna(scene);
    return !scene->overflow;
}

static void multiply(float out[16], const float a[16], const float b[16])
{
    for (unsigned c = 0; c < 4; c++) {
        for (unsigned r = 0; r < 4; r++) {
            out[c*4+r] = a[r]*b[c*4] + a[4+r]*b[c*4+1] + a[8+r]*b[c*4+2] + a[12+r]*b[c*4+3];
        }
    }
}

struct mesh_push scene_terrain(void)
{
    return (struct mesh_push){.clip = {1.0f/aspect,0,0,0, 0,-1,0,0, 0,0,1,0, 0,0,0,1}};
}

struct mesh_push scene_satellite(uint32_t frame)
{
    const float time = tau * (float)(frame % ORBIT_PERIOD) / (float)ORBIT_PERIOD;
    const float pitch = 0.70f + sinf(time + 0.23f) * 0.19f;
    const float yaw = 0.35f + time;
    const float roll = 0.29f + sinf(time * 2.0f + 0.20f) * 0.18f;
    float cp = cosf(pitch), sp = sinf(pitch), cy = cosf(yaw), sy = sinf(yaw);
    float cr = cosf(roll), sr = sinf(roll);
    const float rx[16] = {1,0,0,0, 0,cp,sp,0, 0,-sp,cp,0, 0,0,0,1};
    const float ry[16] = {cy,0,-sy,0, 0,1,0,0, sy,0,cy,0, 0,0,0,1};
    const float rz[16] = {cr,sr,0,0, -sr,cr,0,0, 0,0,1,0, 0,0,0,1};
    const float projection[16] = {2.47f/aspect,0,0,0, 0,-2.47f,0,0, 0,0,-0.520833f,-1,
                                  0,0,-1.041667f,0};
    struct mesh_push push = {0};
    float orientation[16], model[16];
    multiply(orientation, ry, rx);
    multiply(push.rotation, rz, orientation);
    memcpy(model, push.rotation, sizeof(model));
    model[12] = 0.66f;
    model[13] = 0.29f + 0.12f * sinf(time);
    model[14] = -7.0f + 0.21f * cosf(time);
    multiply(push.clip, projection, model);
    return push;
}
