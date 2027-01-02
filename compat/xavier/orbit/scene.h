#ifndef KERUBA_ORBIT_SCENE_H
#define KERUBA_ORBIT_SCENE_H

#include <stdbool.h>
#include <stdint.h>

enum { SCENE_VERTICES = 8192, SCENE_INDICES = 12288 };

struct vertex {
    float position[3];
    float normal[3];
    float color[4];
};

struct scene {
    struct vertex vertices[SCENE_VERTICES];
    uint16_t indices[SCENE_INDICES];
    uint32_t vertex_count;
    uint32_t index_count;
    uint32_t terrain_indices;
    bool overflow;
};

struct mesh_push {
    float clip[16];
    float rotation[16];
};

bool scene_build(struct scene *scene);
struct mesh_push scene_terrain(void);
struct mesh_push scene_satellite(uint32_t frame);

#endif
