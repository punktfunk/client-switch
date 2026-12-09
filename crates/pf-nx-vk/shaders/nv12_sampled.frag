// NV12 where NVDEC wrote it → RGBA, through the sampler. The planes are two images over the
// decoder's surface (in_place.rs): the picture is the Y image's top left, and its chroma starts
// `size.z` rows down the CbCr image. The sampler's CLAMP_TO_EDGE ends at an image's edge, past
// the picture's, so positions clamp here. The colour rows and the chroma siting are
// nv12_csc.frag's; the lane sends only SDR here.
//
// Regenerate: glslc -O nv12_sampled.frag -o nv12_sampled.frag.spv (the .spv is committed).
#version 450

layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec4 frag;

layout(set = 0, binding = 0) uniform sampler2D u_y; // R8_UNORM: the luma plane
layout(set = 0, binding = 1) uniform sampler2D u_c; // R8G8_UNORM: the CbCr plane

layout(push_constant) uniform Csc {
    vec4 r0;
    vec4 r1;
    vec4 r2;
    vec4 params; // nv12_csc.frag's; unused, the stream is SDR
    vec4 size;   // xy: the picture in luma texels, z: the CbCr image's row its chroma starts at
    vec4 texel;  // one over the size in texels of the Y image (xy) and of the CbCr image (zw)
} pc;

void main() {
    vec2 size = pc.size.xy;
    vec2 csize = floor((size + 1.0) * 0.5);
    vec2 ypos = clamp(v_uv * size, vec2(0.5), size - 0.5);
    // Left-cosited 4:2:0 chroma: a quarter chroma texel right of the luma position.
    vec2 cpos = clamp(v_uv * csize + vec2(0.25, 0.0), vec2(0.5), csize - 0.5);
    cpos.y += pc.size.z;
    vec3 yuv = vec3(
        textureLod(u_y, ypos * pc.texel.xy, 0.0).r,
        textureLod(u_c, cpos * pc.texel.zw, 0.0).rg
    );
    vec3 rgb = vec3(
        dot(pc.r0.xyz, yuv) + pc.r0.w,
        dot(pc.r1.xyz, yuv) + pc.r1.w,
        dot(pc.r2.xyz, yuv) + pc.r2.w
    );
    frag = vec4(clamp(rgb, 0.0, 1.0), 1.0);
}
