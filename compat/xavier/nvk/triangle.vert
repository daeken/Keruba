#version 450

// A 64 x 64 viewport maps these points to (8,8), (56,8), and (8,44).
const vec2 positions[3] = vec2[](
    vec2(-0.75, -0.75), vec2(0.75, -0.75), vec2(-0.75, 0.375)
);

void main() {
    gl_Position = vec4(positions[gl_VertexIndex], 0.0, 1.0);
}
