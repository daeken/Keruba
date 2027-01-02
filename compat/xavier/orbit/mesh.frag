#version 450
layout(location = 0) in vec4 material;
layout(location = 1) in vec3 facing;
layout(location = 2) flat in float lit;
layout(location = 0) out vec4 result;
void main()
{
    vec3 color = material.rgb;
    if (lit > 0.5) {
        vec3 n = normalize(facing);
        float dawn = max(dot(n, vec3(-0.704, -0.208, 0.680)), 0.0);
        float sky = max(dot(n, vec3(0.436, 0.775, 0.457)), 0.0);
        float edge = pow(1.0 - abs(n.z), 3.0);
        float sheen = pow(max(dot(n, vec3(-0.41, -0.13, 0.903)), 0.0), 13.0);
        vec3 shading = vec3(0.43, 0.47, 0.57) + dawn * vec3(0.73, 0.52, 0.37)
                     + sky * vec3(0.22, 0.29, 0.34);
        vec3 reflected = edge * vec3(0.075, 0.102, 0.156) + sheen * vec3(0.09, 0.064, 0.035);
        color = mix(color * shading + reflected, color * 1.065, material.a);
    }
    result = vec4(clamp(color, 0.0, 1.0), 1.0);
}
