# Xavier NVK compute control

This headless Vulkan probe runs the same unsigned 32-bit vector addition as the [CUDA client](../cuda/cuda-check.c). Three workgroups of 128 invocations process 257 elements. The CPU verifies every result, the unchanged inputs, and both output guards. The probe requires an NVIDIA integrated GV11B device with the Mesa NVK driver ID and a compute-capable queue. A pass establishes Vulkan compute on Xavier. [Vulkan driver properties](https://docs.vulkan.org/refpages/latest/refpages/source/VkPhysicalDeviceDriverProperties.html)

Build on Linux with a C compiler, Make, Vulkan loader headers and library, and host glslc. From this directory, generate the shader header and compile the client.

    make GLSLC=glslc
    ./build/nvk-compute

For an arm64 cross-build, provide the target Vulkan loader in the cross sysroot. GLSLC selects the host shader compiler, such as /opt/homebrew/bin/glslc. The Makefile generates vector.h in the build directory and embeds the shader in the client.

    make OUT=build-arm64 CC=aarch64-linux-gnu-gcc GLSLC=glslc

On the existing Debian NVK bundle in Alpine, copy the arm64 executable to /opt/nvk/bin/nvk-compute. Mesa 25.0.7 on Xavier uses the experimental Tegra opt-in described in the [triangle probe instructions](../nvk/README.md#using-the-debian-driver-from-alpine).

    VK_DRIVER_FILES=/opt/nvk/nouveau_icd.json NVK_I_WANT_A_BROKEN_VULKAN_DRIVER=1 \
        /opt/nvk/lib/ld-linux-aarch64.so.1 --inhibit-cache --library-path /opt/nvk/lib \
        /opt/nvk/bin/nvk-compute

The probe flushes a host-visible storage buffer, dispatches the shader, records a shader-write-to-host-read dependency, and waits up to ten seconds on the submission fence before invalidating and reading the buffer. Successful readback prints the following line. [Vulkan host visibility rules](https://docs.vulkan.org/refpages/latest/refpages/source/vkInvalidateMappedMemoryRanges.html)

    NVK_COMPUTE_HARDWARE PASS vector_add=257 block=128 groups=3 guard_words=2
