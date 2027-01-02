/* Headless, single-submit Vulkan raster acceptance for Xavier. See README.md. */
#include <inttypes.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <vulkan/vulkan.h>

enum { W = 64, H = 64, STRIDE = W + 4, GUARD = 64, BYTES = 2 * GUARD + STRIDE * H * 4 };
static const VkFormat format = VK_FORMAT_R8G8B8A8_UNORM;
static const uint8_t background[] = {9,17,29,255}, warm[] = {225,87,59,255}, cool[] = {56,178,200,255};
static const uint32_t vert_code[] =
#include "vert.inc"
;
static const uint32_t frag_code[] =
#include "frag.inc"
;

#define VK(call) do { VkResult vk_result_ = (call); if (vk_result_ != VK_SUCCESS) { \
    fprintf(stderr, "%s failed (VkResult %d)\n", #call, vk_result_); exit(2); } } while (0)

static void fail(const char *message) {
    fprintf(stderr, "%s\n", message);
    exit(2);
}

static void *array(uint32_t count, size_t size) {
    void *p = calloc(count ? count : 1, size);
    if (!p) fail("allocation failed");
    return p;
}

struct gpu {
    VkPhysicalDevice physical;
    VkDevice dev;
    uint32_t family;
    VkQueue queue;
    VkPhysicalDeviceMemoryProperties memory;
};

static uint32_t graphics_family(VkPhysicalDevice physical) {
    uint32_t count = 0;
    vkGetPhysicalDeviceQueueFamilyProperties(physical, &count, NULL);
    VkQueueFamilyProperties *families = array(count, sizeof(*families));
    vkGetPhysicalDeviceQueueFamilyProperties(physical, &count, families);
    uint32_t found = UINT32_MAX;
    for (uint32_t i = 0; i < count; i++) {
        if (families[i].queueCount && (families[i].queueFlags & VK_QUEUE_GRAPHICS_BIT)) {
            found = i;
            break;
        }
    }
    free(families);
    return found;
}

static bool has_driver_properties(VkPhysicalDevice physical, uint32_t api) {
    if (api >= VK_API_VERSION_1_2) return true;
    if (api < VK_API_VERSION_1_1) return false;
    uint32_t count = 0;
    VK(vkEnumerateDeviceExtensionProperties(physical, NULL, &count, NULL));
    VkExtensionProperties *extensions = array(count, sizeof(*extensions));
    VK(vkEnumerateDeviceExtensionProperties(physical, NULL, &count, extensions));
    bool present = false;
    for (uint32_t i = 0; i < count; i++) {
        if (!strcmp(extensions[i].extensionName, VK_KHR_DRIVER_PROPERTIES_EXTENSION_NAME)) present = true;
    }
    free(extensions);
    return present;
}

static void select_gpu(struct gpu *gpu, VkInstance instance, bool reference) {
    uint32_t count = 0;
    VK(vkEnumeratePhysicalDevices(instance, &count, NULL));
    VkPhysicalDevice *devices = array(count, sizeof(*devices));
    VK(vkEnumeratePhysicalDevices(instance, &count, devices));
    for (uint32_t i = 0; i < count; i++) {
        VkPhysicalDeviceProperties p;
        vkGetPhysicalDeviceProperties(devices[i], &p);
        printf("candidate=%u name=\"%s\" vendor=0x%04x device=0x%04x type=%u api=%u.%u.%u ",
               i, p.deviceName, p.vendorID, p.deviceID, (unsigned)p.deviceType,
               VK_API_VERSION_MAJOR(p.apiVersion), VK_API_VERSION_MINOR(p.apiVersion),
               VK_API_VERSION_PATCH(p.apiVersion));
        if (!has_driver_properties(devices[i], p.apiVersion)) {
            puts("driver_id=unavailable");
            continue;
        }
        VkPhysicalDeviceDriverProperties driver = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES};
        VkPhysicalDeviceProperties2 properties = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, .pNext = &driver};
        vkGetPhysicalDeviceProperties2(devices[i], &properties);
        printf("driver_id=%u driver=\"%s\" info=\"%s\" driver_version_raw=%u\n",
               (unsigned)driver.driverID, driver.driverName, driver.driverInfo, p.driverVersion);
        bool matches = reference
            ? p.deviceType == VK_PHYSICAL_DEVICE_TYPE_CPU && driver.driverID == VK_DRIVER_ID_MESA_LLVMPIPE
            : p.vendorID == 0x10de && driver.driverID == VK_DRIVER_ID_MESA_NVK &&
              (p.deviceType == VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU || p.deviceType == VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU);
        if (!matches) continue;
        uint32_t family = graphics_family(devices[i]);
        VkFormatProperties fp;
        vkGetPhysicalDeviceFormatProperties(devices[i], format, &fp);
        VkFormatFeatureFlags required = VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BIT | VK_FORMAT_FEATURE_TRANSFER_SRC_BIT;
        if (family == UINT32_MAX || (fp.optimalTilingFeatures & required) != required) continue;
        gpu->physical = devices[i];
        gpu->family = family;
        printf("selected=%u graphics_queue_family=%u\n", i, family);
        break;
    }
    free(devices);
    if (!gpu->physical) fail(reference ? "REFERENCE_ONLY: no compatible Mesa llvmpipe CPU device"
                                      : "HARDWARE: no compatible NVIDIA GPU with Mesa NVK");
    vkGetPhysicalDeviceMemoryProperties(gpu->physical, &gpu->memory);
    for (uint32_t i = 0; i < gpu->memory.memoryHeapCount; ++i) {
        const VkMemoryHeap *heap = &gpu->memory.memoryHeaps[i];
        printf("heap=%u bytes=%" PRIu64 " flags=%#x local=%u\n", i, heap->size,
               heap->flags, !!(heap->flags & VK_MEMORY_HEAP_DEVICE_LOCAL_BIT));
    }
    for (uint32_t i = 0; i < gpu->memory.memoryTypeCount; ++i) {
        const VkMemoryType *type = &gpu->memory.memoryTypes[i];
        const VkMemoryPropertyFlags flags = type->propertyFlags;
        printf("memory_type=%u heap=%u flags=%#x local=%u visible=%u coherent=%u cached=%u\n",
               i, type->heapIndex, flags,
               !!(flags & VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT),
               !!(flags & VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT),
               !!(flags & VK_MEMORY_PROPERTY_HOST_COHERENT_BIT),
               !!(flags & VK_MEMORY_PROPERTY_HOST_CACHED_BIT));
    }
    const float priority = 1.0f;
    VkDeviceQueueCreateInfo q = {.sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, .queueFamilyIndex = gpu->family,
                                 .queueCount = 1, .pQueuePriorities = &priority};
    VkDeviceCreateInfo info = {.sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, .queueCreateInfoCount = 1, .pQueueCreateInfos = &q};
    VK(vkCreateDevice(gpu->physical, &info, NULL, &gpu->dev));
    vkGetDeviceQueue(gpu->dev, gpu->family, 0, &gpu->queue);
}

static VkDeviceMemory allocate(struct gpu *gpu, VkMemoryRequirements req,
                               VkMemoryPropertyFlags required, VkMemoryPropertyFlags preferred) {
    for (int pass = 0; pass < 2; pass++) {
        VkMemoryPropertyFlags want = required | (pass ? 0 : preferred);
        for (uint32_t i = 0; i < gpu->memory.memoryTypeCount; i++) {
            if (!(req.memoryTypeBits & (1u << i)) || (gpu->memory.memoryTypes[i].propertyFlags & want) != want) continue;
            VkMemoryAllocateInfo allocation = {.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
                .allocationSize = req.size, .memoryTypeIndex = i};
            VkDeviceMemory memory;
            VK(vkAllocateMemory(gpu->dev, &allocation, NULL, &memory));
            return memory;
        }
    }
    fail("no compatible Vulkan memory type");
    return VK_NULL_HANDLE;
}

struct target {
    VkImage image;
    VkImageView view;
    VkDeviceMemory image_memory;
    VkBuffer readback;
    VkDeviceMemory host_memory;
    uint8_t *pixels;
    VkMappedMemoryRange range;
};

static const VkImageSubresourceRange rgba_range = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};

static void create_target(struct gpu *g, struct target *t) {
    VkImageCreateInfo image = {.sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, .imageType = VK_IMAGE_TYPE_2D,
        .format = format, .extent = {W,H,1}, .mipLevels = 1, .arrayLayers = 1, .samples = VK_SAMPLE_COUNT_1_BIT,
        .tiling = VK_IMAGE_TILING_OPTIMAL, .usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
        .sharingMode = VK_SHARING_MODE_EXCLUSIVE, .initialLayout = VK_IMAGE_LAYOUT_UNDEFINED};
    VK(vkCreateImage(g->dev, &image, NULL, &t->image));
    VkMemoryRequirements req;
    vkGetImageMemoryRequirements(g->dev, t->image, &req);
    t->image_memory = allocate(g, req, 0, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT);
    VK(vkBindImageMemory(g->dev, t->image, t->image_memory, 0));
    VkImageViewCreateInfo view = {.sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = t->image,
        .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = format, .subresourceRange = rgba_range};
    VK(vkCreateImageView(g->dev, &view, NULL, &t->view));
    VkBufferCreateInfo buffer = {.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = BYTES,
        .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT, .sharingMode = VK_SHARING_MODE_EXCLUSIVE};
    VK(vkCreateBuffer(g->dev, &buffer, NULL, &t->readback));
    vkGetBufferMemoryRequirements(g->dev, t->readback, &req);
    t->host_memory = allocate(g, req, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT, VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    VK(vkBindBufferMemory(g->dev, t->readback, t->host_memory, 0));
    void *mapped;
    VK(vkMapMemory(g->dev, t->host_memory, 0, VK_WHOLE_SIZE, 0, &mapped));
    t->pixels = mapped;
    memset(t->pixels, 0xa5, BYTES);
    t->range = (VkMappedMemoryRange){.sType = VK_STRUCTURE_TYPE_MAPPED_MEMORY_RANGE,
                                     .memory = t->host_memory, .size = VK_WHOLE_SIZE};
    VK(vkFlushMappedMemoryRanges(g->dev, 1, &t->range));
}

struct draw {
    VkRenderPass pass;
    VkFramebuffer fb;
    VkPipelineLayout layout;
    VkPipeline pipeline;
};

static VkShaderModule shader(VkDevice dev, const uint32_t *code, size_t bytes) {
    VkShaderModuleCreateInfo info = {.sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, .codeSize = bytes, .pCode = code};
    VkShaderModule module;
    VK(vkCreateShaderModule(dev, &info, NULL, &module));
    return module;
}

static void create_draw(VkDevice dev, VkImageView view, struct draw *d) {
    VkAttachmentDescription attachment = {.format = format, .samples = VK_SAMPLE_COUNT_1_BIT,
        .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR, .storeOp = VK_ATTACHMENT_STORE_OP_STORE,
        .stencilLoadOp = VK_ATTACHMENT_LOAD_OP_DONT_CARE, .stencilStoreOp = VK_ATTACHMENT_STORE_OP_DONT_CARE,
        .initialLayout = VK_IMAGE_LAYOUT_UNDEFINED, .finalLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL};
    VkAttachmentReference color = {0, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL};
    VkSubpassDescription subpass = {.pipelineBindPoint = VK_PIPELINE_BIND_POINT_GRAPHICS,
        .colorAttachmentCount = 1, .pColorAttachments = &color};
    VkRenderPassCreateInfo rp = {.sType = VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO, .attachmentCount = 1,
        .pAttachments = &attachment, .subpassCount = 1, .pSubpasses = &subpass};
    VK(vkCreateRenderPass(dev, &rp, NULL, &d->pass));
    VkFramebufferCreateInfo fb = {.sType = VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO, .renderPass = d->pass,
        .attachmentCount = 1, .pAttachments = &view, .width = W, .height = H, .layers = 1};
    VK(vkCreateFramebuffer(dev, &fb, NULL, &d->fb));
    VkPipelineLayoutCreateInfo layout = {.sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO};
    VK(vkCreatePipelineLayout(dev, &layout, NULL, &d->layout));
    VkPipelineShaderStageCreateInfo stages[] = {
        {.sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_VERTEX_BIT,
         .module = shader(dev, vert_code, sizeof(vert_code)), .pName = "main"},
        {.sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_FRAGMENT_BIT,
         .module = shader(dev, frag_code, sizeof(frag_code)), .pName = "main"}
    };
    VkPipelineVertexInputStateCreateInfo vertex = {.sType = VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO};
    VkPipelineInputAssemblyStateCreateInfo assembly = {.sType = VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
        .topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST};
    VkViewport viewport = {0,0,W,H,0.0f,1.0f};
    VkRect2D scissor = {{0,0},{W,H}};
    VkPipelineViewportStateCreateInfo vp = {.sType = VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO,
        .viewportCount = 1, .pViewports = &viewport, .scissorCount = 1, .pScissors = &scissor};
    VkPipelineRasterizationStateCreateInfo raster = {.sType = VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO,
        .polygonMode = VK_POLYGON_MODE_FILL, .cullMode = VK_CULL_MODE_NONE, .frontFace = VK_FRONT_FACE_COUNTER_CLOCKWISE,
        .lineWidth = 1.0f};
    VkPipelineMultisampleStateCreateInfo ms = {.sType = VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
        .rasterizationSamples = VK_SAMPLE_COUNT_1_BIT};
    VkPipelineColorBlendAttachmentState rgba = {.colorWriteMask = VK_COLOR_COMPONENT_R_BIT | VK_COLOR_COMPONENT_G_BIT |
        VK_COLOR_COMPONENT_B_BIT | VK_COLOR_COMPONENT_A_BIT};
    VkPipelineColorBlendStateCreateInfo blend = {.sType = VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO,
        .attachmentCount = 1, .pAttachments = &rgba};
    VkGraphicsPipelineCreateInfo pipeline = {.sType = VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO, .stageCount = 2,
        .pStages = stages, .pVertexInputState = &vertex, .pInputAssemblyState = &assembly, .pViewportState = &vp,
        .pRasterizationState = &raster, .pMultisampleState = &ms, .pColorBlendState = &blend,
        .layout = d->layout, .renderPass = d->pass};
    VK(vkCreateGraphicsPipelines(dev, VK_NULL_HANDLE, 1, &pipeline, NULL, &d->pipeline));
    for (size_t i = 0; i < 2; i++) vkDestroyShaderModule(dev, stages[i].module, NULL);
}

static void render(struct gpu *g, const struct draw *d, struct target *t) {
    VkCommandPool pool;
    VkCommandPoolCreateInfo pool_info = {.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .queueFamilyIndex = g->family};
    VK(vkCreateCommandPool(g->dev, &pool_info, NULL, &pool));
    VkCommandBuffer cmd;
    VkCommandBufferAllocateInfo alloc = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = pool,
        .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1};
    VK(vkAllocateCommandBuffers(g->dev, &alloc, &cmd));
    VkCommandBufferBeginInfo begin = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
        .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT};
    VK(vkBeginCommandBuffer(cmd, &begin));
    VkClearValue clear = {0};
    for (int i = 0; i < 4; i++) clear.color.float32[i] = background[i] / 255.0f;
    VkRenderPassBeginInfo pass = {.sType = VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO, .renderPass = d->pass,
        .framebuffer = d->fb, .renderArea = {{0,0},{W,H}}, .clearValueCount = 1, .pClearValues = &clear};
    vkCmdBeginRenderPass(cmd, &pass, VK_SUBPASS_CONTENTS_INLINE);
    vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, d->pipeline);
    vkCmdDraw(cmd, 3, 1, 0, 0);
    vkCmdEndRenderPass(cmd);
    VkImageMemoryBarrier to_copy = {.sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
        .srcAccessMask = VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT, .dstAccessMask = VK_ACCESS_TRANSFER_READ_BIT,
        .oldLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, .newLayout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
        .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
        .image = t->image, .subresourceRange = rgba_range};
    vkCmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
                         0, 0,NULL, 0,NULL, 1,&to_copy);
    VkBufferImageCopy copy = {.bufferOffset = GUARD, .bufferRowLength = STRIDE,
        .imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT,0,0,1}, .imageExtent = {W,H,1}};
    vkCmdCopyImageToBuffer(cmd, t->image, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, t->readback, 1, &copy);
    VkBufferMemoryBarrier to_host = {.sType = VK_STRUCTURE_TYPE_BUFFER_MEMORY_BARRIER,
        .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT, .dstAccessMask = VK_ACCESS_HOST_READ_BIT,
        .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
        .buffer = t->readback, .size = VK_WHOLE_SIZE};
    vkCmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT, 0, 0,NULL, 1,&to_host, 0,NULL);
    VK(vkEndCommandBuffer(cmd));
    VkFence fence;
    VkFenceCreateInfo fence_info = {.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
    VK(vkCreateFence(g->dev, &fence_info, NULL, &fence));
    VkSubmitInfo submit = {.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cmd};
    VK(vkQueueSubmit(g->queue, 1, &submit, fence));
    VK(vkWaitForFences(g->dev, 1, &fence, VK_TRUE, UINT64_C(10000000000)));
    VK(vkInvalidateMappedMemoryRanges(g->dev, 1, &t->range));
    vkDestroyFence(g->dev, fence, NULL);
    vkDestroyCommandPool(g->dev, pool, NULL);
}

static const uint8_t *pixel(const uint8_t *base, unsigned x, unsigned y) {
    return base + GUARD + 4 * (y * STRIDE + x);
}

static bool validate(const uint8_t *base) {
    unsigned inside = 0, outside = 0, mismatch = 0, guards = 0, guard_errors = 0;
    for (unsigned y = 0; y < H; y++) {
        for (unsigned x = 0; x < W; x++) {
            // Signed edge test at (x+1/2,y+1/2). No center lies on any edge.
            bool covered = x >= 8 && y >= 8 && 3 * (2*x+1) + 4 * (2*y+1) < 400;
            const uint8_t *expected = background;
            if (covered) {
                expected = ((x / 8 + y / 8) % 2) == 0 ? warm : cool;
                inside++;
            } else {
                outside++;
            }
            const uint8_t *got = pixel(base,x,y);
            if (memcmp(got, expected, 4)) {
                if (!mismatch) fprintf(stderr, "first_mismatch=(%u,%u) expected=%02x%02x%02x%02x got=%02x%02x%02x%02x\n",
                                       x,y,expected[0],expected[1],expected[2],expected[3],got[0],got[1],got[2],got[3]);
                mismatch++;
            }
        }
    }
    for (unsigned i = 0; i < BYTES; i++) {
        if (i >= GUARD && i < BYTES-GUARD && (i-GUARD) % (4*STRIDE) < 4*W) continue;
        guards++;
        if (base[i] != 0xa5) {
            if (!guard_errors) fprintf(stderr, "first_bad_guard=byte_%u got=%02x\n", i, base[i]);
            guard_errors++;
        }
    }
    const unsigned samples[][2] = {{12,12},{20,12},{55,8},{32,32},{63,63}};
    for (size_t i = 0; i < sizeof(samples)/sizeof(samples[0]); i++) {
        unsigned x = samples[i][0], y = samples[i][1];
        const uint8_t *v = pixel(base,x,y);
        printf("pixel=(%u,%u) rgba=%02x%02x%02x%02x\n", x,y,v[0],v[1],v[2],v[3]);
    }
    printf("triangle_pixels=%u clear_pixels=%u pixel_mismatches=%u guard_bytes=%u guard_errors=%u\n",
           inside,outside,mismatch,guards,guard_errors);
    return inside == 864 && outside == 3232 && !mismatch && guards == 1152 && !guard_errors;
}

static void write_ppm(const char *name, const uint8_t *base) {
    FILE *out = fopen(name,"wb");
    if (!out) {perror(name); exit(2);}
    if (fprintf(out,"P6\n%d %d\n255\n",W,H) < 0) fail("PPM header write failed");
    for (unsigned y = 0; y < H; y++)
        for (unsigned x = 0; x < W; x++)
            if (fwrite(pixel(base,x,y), 1, 3, out) != 3) fail("PPM pixel write failed");
    if (fclose(out)) {perror(name); exit(2);}
}

int main(int argc, char **argv) {
    bool reference = false;
    const char *ppm = NULL;
    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i],"--reference-llvmpipe") && !reference) reference = true;
        else if (!strcmp(argv[i],"--ppm") && i + 1 < argc && !ppm) ppm = argv[++i];
        else fail("usage: nvk-triangle [--reference-llvmpipe] [--ppm PATH]");
    }
    setvbuf(stdout, NULL, _IONBF, 0);
    const char *mode = reference ? "SOFTWARE_REFERENCE_ONLY" : "NVIDIA_NVK_HARDWARE";
    printf("mode=%s\n", mode);
    VkApplicationInfo app = {.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO, .pApplicationName = "Keruba offscreen triangle",
        .apiVersion = VK_API_VERSION_1_2};
    VkInstanceCreateInfo ci = {.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app};
    VkInstance instance;
    VK(vkCreateInstance(&ci, NULL, &instance));
    struct gpu gpu = {0};
    struct draw d = {0};
    struct target t = {0};
    select_gpu(&gpu, instance, reference);
    create_target(&gpu,&t);
    create_draw(gpu.dev,t.view,&d);
    render(&gpu,&d,&t);
    bool ok = validate(t.pixels);
    if (ppm) write_ppm(ppm,t.pixels);
    vkDestroyPipeline(gpu.dev, d.pipeline, NULL);
    vkDestroyPipelineLayout(gpu.dev, d.layout, NULL);
    vkDestroyFramebuffer(gpu.dev, d.fb, NULL);
    vkDestroyRenderPass(gpu.dev, d.pass, NULL);
    vkUnmapMemory(gpu.dev, t.host_memory);
    vkDestroyBuffer(gpu.dev, t.readback, NULL);
    vkFreeMemory(gpu.dev, t.host_memory, NULL);
    vkDestroyImageView(gpu.dev, t.view, NULL);
    vkDestroyImage(gpu.dev, t.image, NULL);
    vkFreeMemory(gpu.dev, t.image_memory, NULL);
    vkDestroyDevice(gpu.dev, NULL);
    vkDestroyInstance(instance, NULL);
    printf("%s %s\n", mode, ok ? "PASS" : "FAIL");
    return ok ? 0 : 1;
}
