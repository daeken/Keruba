#version 450
layout(push_constant) uniform Draw {
    mat4 clip;
    mat4 rotation;
} draw;
layout(location = 0) in vec3 position;
layout(location = 1) in vec3 normal;
layout(location = 2) in vec4 color;
layout(location = 0) out vec4 material;
layout(location = 1) out vec3 facing;
layout(location = 2) flat out float lit;
void main()
{
    gl_Position = draw.clip * vec4(position, 1.0);
    material = color;
    facing = mat3(draw.rotation) * normal;
    lit = draw.rotation[3][3];
}
