#version 450

layout(location = 0) out vec4 color;

void main() {
    uvec2 pixel = uvec2(gl_FragCoord.xy);
    bool warm = ((pixel.x / 8u + pixel.y / 8u) & 1u) == 0u;
    vec3 ink = warm ? vec3(225, 87, 59) : vec3(56, 178, 200);
    color = vec4(ink / 255.0, 1.0);
}
