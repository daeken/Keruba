#define _POSIX_C_SOURCE 200809L
#include "orbit.h"
#include "scene.h"

#include <inttypes.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <vulkan/vulkan.h>

enum { GUARD = 64, ROW_TEXELS = ORBIT_WIDTH + 4, STRIDE = ROW_TEXELS * 4,
       READBACK_BYTES = 2 * GUARD + STRIDE * ORBIT_HEIGHT };

static const VkFormat color_format = VK_FORMAT_R8G8B8A8_UNORM;
static const VkImageSubresourceRange color_range = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};

static const uint32_t sky_vert[] =
#include "sky-vert.inc"
;
static const uint32_t sky_frag[] =
#include "sky-frag.inc"
;
static const uint32_t mesh_vert[] =
#include "mesh-vert.inc"
;
static const uint32_t mesh_frag[] =
#include "mesh-frag.inc"
;

_Static_assert(sizeof(struct mesh_push) == 128, "Vulkan push constant layout");
_Static_assert(SCENE_VERTICES <= UINT16_MAX, "Vulkan index format");

#define VK(call) do { \
    VkResult vk_result_ = (call); \
    if (vk_result_ != VK_SUCCESS) { \
        fprintf(stderr, "%s failed with VkResult %d\n", #call, vk_result_); \
        exit(2); \
    } \
} while (0)

static void fail(const char *message)
{
    fprintf(stderr, "%s\n", message);
    exit(2);
}

static void *zeroed(size_t count, size_t size)
{
    void *p = calloc(count ? count : 1, size);
    if (!p) fail("allocation failed");
    return p;
}

struct gpu {
    VkInstance instance;
    VkPhysicalDevice physical;
    VkDevice device;
    VkQueue queue;
    uint32_t family;
    VkPhysicalDeviceMemoryProperties memory;
    VkFormat depth;
};

static uint32_t graphics_family(VkPhysicalDevice physical)
{
    uint32_t count = 0;
    vkGetPhysicalDeviceQueueFamilyProperties(physical, &count, NULL);
    VkQueueFamilyProperties *families = zeroed(count, sizeof(*families));
    vkGetPhysicalDeviceQueueFamilyProperties(physical, &count, families);
    uint32_t selected = UINT32_MAX;
    for (uint32_t i = 0; i < count; i++) {
        if (families[i].queueCount != 0 && (families[i].queueFlags & VK_QUEUE_GRAPHICS_BIT)) {
            selected = i;
            break;
        }
    }
    free(families);
    return selected;
}

static bool driver_properties_available(VkPhysicalDevice physical, uint32_t api)
{
    if (api >= VK_API_VERSION_1_2) return true;
    if (api < VK_API_VERSION_1_1) return false;
    uint32_t count;
    VK(vkEnumerateDeviceExtensionProperties(physical, NULL, &count, NULL));
    VkExtensionProperties *extensions = zeroed(count, sizeof(*extensions));
    VK(vkEnumerateDeviceExtensionProperties(physical, NULL, &count, extensions));
    bool found = false;
    for (uint32_t i = 0; i < count; i++) {
        if (strcmp(extensions[i].extensionName, VK_KHR_DRIVER_PROPERTIES_EXTENSION_NAME) == 0) {
            found = true;
            break;
        }
    }
    free(extensions);
    return found;
}

static bool format_has(VkPhysicalDevice physical, VkFormat format, VkFormatFeatureFlags wanted)
{
    VkFormatProperties properties;
    vkGetPhysicalDeviceFormatProperties(physical, format, &properties);
    return (properties.optimalTilingFeatures & wanted) == wanted;
}

static void create_gpu(struct gpu *g, bool reference)
{
    VkApplicationInfo app = {.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO,
        .pApplicationName = "Keruba Orbital Dawn", .apiVersion = VK_API_VERSION_1_2};
    VkInstanceCreateInfo instance = {.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app};
    VK(vkCreateInstance(&instance, NULL, &g->instance));
    uint32_t count = 0;
    VK(vkEnumeratePhysicalDevices(g->instance, &count, NULL));
    VkPhysicalDevice *devices = zeroed(count, sizeof(*devices));
    VK(vkEnumeratePhysicalDevices(g->instance, &count, devices));
    for (uint32_t i = 0; i < count; i++) {
        VkPhysicalDeviceProperties id;
        vkGetPhysicalDeviceProperties(devices[i], &id);
        if (!driver_properties_available(devices[i], id.apiVersion)) {
            printf("candidate=%u name=\"%s\" driver_id=unavailable\n", i, id.deviceName);
            continue;
        }
        VkPhysicalDeviceDriverProperties driver = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES};
        VkPhysicalDeviceProperties2 details = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, .pNext = &driver};
        vkGetPhysicalDeviceProperties2(devices[i], &details);
        printf("candidate=%u name=\"%s\" vendor=0x%04x device=0x%04x type=%u driver_id=%u driver=\"%s\" info=\"%s\"\n",
               i, id.deviceName, id.vendorID, id.deviceID, (unsigned)id.deviceType,
               (unsigned)driver.driverID, driver.driverName, driver.driverInfo);
        bool hardware = id.vendorID == 0x10de && driver.driverID == VK_DRIVER_ID_MESA_NVK &&
            (id.deviceType == VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU ||
             id.deviceType == VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU);
        bool cpu = id.deviceType == VK_PHYSICAL_DEVICE_TYPE_CPU && driver.driverID == VK_DRIVER_ID_MESA_LLVMPIPE;
        if (!(reference ? cpu : hardware)) continue;
        uint32_t family = graphics_family(devices[i]);
        if (family == UINT32_MAX || !format_has(devices[i], color_format,
                VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BIT | VK_FORMAT_FEATURE_TRANSFER_SRC_BIT)) continue;
        const VkFormat depth_choices[] = {VK_FORMAT_D32_SFLOAT, VK_FORMAT_D16_UNORM};
        for (size_t j = 0; j < sizeof(depth_choices) / sizeof(depth_choices[0]); j++) {
            if (format_has(devices[i], depth_choices[j], VK_FORMAT_FEATURE_DEPTH_STENCIL_ATTACHMENT_BIT)) {
                g->depth = depth_choices[j];
                break;
            }
        }
        if (g->depth == VK_FORMAT_UNDEFINED) continue;
        g->physical = devices[i];
        g->family = family;
        printf("selected=%u graphics_queue_family=%u depth_format=%u api=%u.%u.%u\n", i, family,
               (unsigned)g->depth, VK_API_VERSION_MAJOR(id.apiVersion),
               VK_API_VERSION_MINOR(id.apiVersion), VK_API_VERSION_PATCH(id.apiVersion));
        break;
    }
    free(devices);
    if (!g->physical) fail(reference ? "No compatible Mesa llvmpipe CPU device"
                                     : "No compatible NVIDIA GPU running Mesa NVK");
    const float priority = 1.0f;
    VkDeviceQueueCreateInfo queue = {.sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
        .queueFamilyIndex = g->family, .queueCount = 1, .pQueuePriorities = &priority};
    VkDeviceCreateInfo device = {.sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
        .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue};
    VK(vkCreateDevice(g->physical, &device, NULL, &g->device));
    vkGetDeviceQueue(g->device, g->family, 0, &g->queue);
    vkGetPhysicalDeviceMemoryProperties(g->physical, &g->memory);
}

static VkDeviceMemory allocate(const struct gpu *g, VkMemoryRequirements req,
                               VkMemoryPropertyFlags required, VkMemoryPropertyFlags preferred)
{
    for (unsigned pass = 0; pass < 2; pass++) {
        VkMemoryPropertyFlags wanted = required | (pass == 0 ? preferred : 0);
        for (uint32_t i = 0; i < g->memory.memoryTypeCount; i++) {
            if (!(req.memoryTypeBits & (1u << i)) ||
                (g->memory.memoryTypes[i].propertyFlags & wanted) != wanted) continue;
            VkMemoryAllocateInfo info = {.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
                .allocationSize = req.size, .memoryTypeIndex = i};
            VkDeviceMemory memory;
            VK(vkAllocateMemory(g->device, &info, NULL, &memory));
            return memory;
        }
    }
    fail("No compatible Vulkan memory type");
    return VK_NULL_HANDLE;
}

struct image {
    VkImage image;
    VkImageView view;
    VkDeviceMemory memory;
};

static void create_image(const struct gpu *g, struct image *result, VkFormat format,
                         VkImageUsageFlags usage, VkImageAspectFlags aspect)
{
    VkImageCreateInfo image = {.sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
        .imageType = VK_IMAGE_TYPE_2D, .format = format, .extent = {ORBIT_WIDTH, ORBIT_HEIGHT, 1},
        .mipLevels = 1, .arrayLayers = 1, .samples = VK_SAMPLE_COUNT_1_BIT,
        .tiling = VK_IMAGE_TILING_OPTIMAL, .usage = usage, .sharingMode = VK_SHARING_MODE_EXCLUSIVE,
        .initialLayout = VK_IMAGE_LAYOUT_UNDEFINED};
    VK(vkCreateImage(g->device, &image, NULL, &result->image));
    VkMemoryRequirements req;
    vkGetImageMemoryRequirements(g->device, result->image, &req);
    result->memory = allocate(g, req, 0, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT);
    VK(vkBindImageMemory(g->device, result->image, result->memory, 0));
    VkImageViewCreateInfo view = {.sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
        .image = result->image, .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = format,
        .subresourceRange = {aspect, 0, 1, 0, 1}};
    VK(vkCreateImageView(g->device, &view, NULL, &result->view));
}

static void destroy_image(VkDevice device, const struct image *image)
{
    vkDestroyImageView(device, image->view, NULL);
    vkDestroyImage(device, image->image, NULL);
    vkFreeMemory(device, image->memory, NULL);
}

struct buffer {
    VkBuffer buffer;
    VkDeviceMemory memory;
    uint8_t *map;
};

static VkMappedMemoryRange mapped(const struct buffer *b)
{
    return (VkMappedMemoryRange){.sType = VK_STRUCTURE_TYPE_MAPPED_MEMORY_RANGE,
                                 .memory = b->memory, .size = VK_WHOLE_SIZE};
}

static void create_buffer(const struct gpu *g, struct buffer *b, VkDeviceSize bytes,
                          VkBufferUsageFlags usage, VkMemoryPropertyFlags preferred)
{
    VkBufferCreateInfo info = {.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
        .size = bytes, .usage = usage, .sharingMode = VK_SHARING_MODE_EXCLUSIVE};
    VK(vkCreateBuffer(g->device, &info, NULL, &b->buffer));
    VkMemoryRequirements req;
    vkGetBufferMemoryRequirements(g->device, b->buffer, &req);
    b->memory = allocate(g, req, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT, preferred);
    VK(vkBindBufferMemory(g->device, b->buffer, b->memory, 0));
    void *map;
    VK(vkMapMemory(g->device, b->memory, 0, VK_WHOLE_SIZE, 0, &map));
    b->map = map;
}

static void destroy_buffer(VkDevice device, const struct buffer *b)
{
    if (b->map) vkUnmapMemory(device, b->memory);
    vkDestroyBuffer(device, b->buffer, NULL);
    vkFreeMemory(device, b->memory, NULL);
}

struct renderer {
    struct image color;
    struct image depth;
    struct buffer readback;
    struct buffer mesh;
    uint32_t terrain_indices;
    uint32_t index_count;
    VkDeviceSize index_offset;
    VkRenderPass pass;
    VkFramebuffer framebuffer;
    VkPipelineLayout layout;
    VkPipeline sky_pipeline;
    VkPipeline mesh_pipeline;
    VkCommandPool commands;
    VkCommandBuffer command;
    VkFence fence;
};

static void upload_scene(const struct gpu *g, struct renderer *r)
{
    struct scene *scene = zeroed(1, sizeof(*scene));
    if (!scene_build(scene)) fail("Scene geometry exceeds its reserved capacity");
    const size_t vertices = sizeof(scene->vertices[0]) * scene->vertex_count;
    const size_t indices = sizeof(scene->indices[0]) * scene->index_count;
    r->index_offset = (vertices + 3) & ~(VkDeviceSize)3;
    r->terrain_indices = scene->terrain_indices;
    r->index_count = scene->index_count;
    create_buffer(g, &r->mesh, r->index_offset + indices,
                  VK_BUFFER_USAGE_VERTEX_BUFFER_BIT | VK_BUFFER_USAGE_INDEX_BUFFER_BIT,
                  VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    memcpy(r->mesh.map, scene->vertices, vertices);
    memcpy(r->mesh.map + r->index_offset, scene->indices, indices);
    VkMappedMemoryRange range = mapped(&r->mesh);
    VK(vkFlushMappedMemoryRanges(g->device, 1, &range));
    vkUnmapMemory(g->device, r->mesh.memory);
    r->mesh.map = NULL;
    printf("geometry vertices=%u mountain_triangles=%u spacecraft_triangles=%u\n", scene->vertex_count,
           r->terrain_indices / 3, (r->index_count - r->terrain_indices) / 3);
    free(scene);
}

static void create_pass(const struct gpu *g, struct renderer *r)
{
    const VkAttachmentDescription attachments[] = {
        {.format = color_format, .samples = VK_SAMPLE_COUNT_1_BIT,
         .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR, .storeOp = VK_ATTACHMENT_STORE_OP_STORE,
         .stencilLoadOp = VK_ATTACHMENT_LOAD_OP_DONT_CARE, .stencilStoreOp = VK_ATTACHMENT_STORE_OP_DONT_CARE,
         .initialLayout = VK_IMAGE_LAYOUT_UNDEFINED, .finalLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL},
        {.format = g->depth, .samples = VK_SAMPLE_COUNT_1_BIT,
         .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR, .storeOp = VK_ATTACHMENT_STORE_OP_DONT_CARE,
         .stencilLoadOp = VK_ATTACHMENT_LOAD_OP_DONT_CARE, .stencilStoreOp = VK_ATTACHMENT_STORE_OP_DONT_CARE,
         .initialLayout = VK_IMAGE_LAYOUT_UNDEFINED, .finalLayout = VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL},
    };
    const VkAttachmentReference color = {0, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL};
    const VkAttachmentReference depth = {1, VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL};
    VkSubpassDescription subpass = {.pipelineBindPoint = VK_PIPELINE_BIND_POINT_GRAPHICS,
        .colorAttachmentCount = 1, .pColorAttachments = &color, .pDepthStencilAttachment = &depth};
    VkRenderPassCreateInfo pass = {.sType = VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO,
        .attachmentCount = 2, .pAttachments = attachments, .subpassCount = 1, .pSubpasses = &subpass};
    VK(vkCreateRenderPass(g->device, &pass, NULL, &r->pass));
    const VkImageView views[] = {r->color.view, r->depth.view};
    const VkFramebufferCreateInfo framebuffer = {.sType = VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO,
        .renderPass = r->pass, .attachmentCount = 2, .pAttachments = views,
        .width = ORBIT_WIDTH, .height = ORBIT_HEIGHT, .layers = 1};
    VK(vkCreateFramebuffer(g->device, &framebuffer, NULL, &r->framebuffer));
    const VkPushConstantRange push = {.stageFlags = VK_SHADER_STAGE_VERTEX_BIT, .size = sizeof(struct mesh_push)};
    VkPipelineLayoutCreateInfo layout = {.sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
        .pushConstantRangeCount = 1, .pPushConstantRanges = &push};
    VK(vkCreatePipelineLayout(g->device, &layout, NULL, &r->layout));
}

static VkShaderModule shader(VkDevice device, const uint32_t *code, size_t bytes)
{
    VkShaderModuleCreateInfo info = {.sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
        .codeSize = bytes, .pCode = code};
    VkShaderModule module;
    VK(vkCreateShaderModule(device, &info, NULL, &module));
    return module;
}

static VkPipeline pipeline(VkDevice device, const struct renderer *r, bool mesh)
{
    VkPipelineShaderStageCreateInfo stages[] = {
        {.sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_VERTEX_BIT,
         .module = mesh ? shader(device, mesh_vert, sizeof(mesh_vert)) : shader(device, sky_vert, sizeof(sky_vert)),
         .pName = "main"},
        {.sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_FRAGMENT_BIT,
         .module = mesh ? shader(device, mesh_frag, sizeof(mesh_frag)) : shader(device, sky_frag, sizeof(sky_frag)),
         .pName = "main"},
    };
    const VkVertexInputBindingDescription binding = {0, sizeof(struct vertex), VK_VERTEX_INPUT_RATE_VERTEX};
    const VkVertexInputAttributeDescription attributes[] = {
        {0, 0, VK_FORMAT_R32G32B32_SFLOAT, offsetof(struct vertex, position)},
        {1, 0, VK_FORMAT_R32G32B32_SFLOAT, offsetof(struct vertex, normal)},
        {2, 0, VK_FORMAT_R32G32B32A32_SFLOAT, offsetof(struct vertex, color)},
    };
    VkPipelineVertexInputStateCreateInfo input = {.sType = VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO,
        .vertexBindingDescriptionCount = mesh ? 1 : 0, .pVertexBindingDescriptions = &binding,
        .vertexAttributeDescriptionCount = mesh ? 3 : 0, .pVertexAttributeDescriptions = attributes};
    VkPipelineInputAssemblyStateCreateInfo assembly = {.sType = VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
        .topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST};
    const VkViewport viewport = {0, 0, ORBIT_WIDTH, ORBIT_HEIGHT, 0, 1};
    const VkRect2D scissor = {{0,0}, {ORBIT_WIDTH, ORBIT_HEIGHT}};
    VkPipelineViewportStateCreateInfo view = {.sType = VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO,
        .viewportCount = 1, .pViewports = &viewport, .scissorCount = 1, .pScissors = &scissor};
    VkPipelineRasterizationStateCreateInfo raster = {.sType = VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO,
        .polygonMode = VK_POLYGON_MODE_FILL, .cullMode = VK_CULL_MODE_NONE,
        .frontFace = VK_FRONT_FACE_COUNTER_CLOCKWISE, .lineWidth = 1.0f};
    VkPipelineMultisampleStateCreateInfo samples = {.sType = VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
        .rasterizationSamples = VK_SAMPLE_COUNT_1_BIT};
    VkPipelineDepthStencilStateCreateInfo depth = {.sType = VK_STRUCTURE_TYPE_PIPELINE_DEPTH_STENCIL_STATE_CREATE_INFO,
        .depthTestEnable = mesh, .depthWriteEnable = mesh, .depthCompareOp = VK_COMPARE_OP_LESS};
    const VkPipelineColorBlendAttachmentState rgba = {.colorWriteMask = VK_COLOR_COMPONENT_R_BIT |
        VK_COLOR_COMPONENT_G_BIT | VK_COLOR_COMPONENT_B_BIT | VK_COLOR_COMPONENT_A_BIT};
    VkPipelineColorBlendStateCreateInfo blend = {.sType = VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO,
        .attachmentCount = 1, .pAttachments = &rgba};
    VkGraphicsPipelineCreateInfo info = {.sType = VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
        .stageCount = 2, .pStages = stages, .pVertexInputState = &input, .pInputAssemblyState = &assembly,
        .pViewportState = &view, .pRasterizationState = &raster, .pMultisampleState = &samples,
        .pDepthStencilState = &depth, .pColorBlendState = &blend, .layout = r->layout, .renderPass = r->pass};
    VkPipeline result;
    VK(vkCreateGraphicsPipelines(device, VK_NULL_HANDLE, 1, &info, NULL, &result));
    for (size_t i = 0; i < 2; i++) vkDestroyShaderModule(device, stages[i].module, NULL);
    return result;
}

static void create_renderer(const struct gpu *g, struct renderer *r)
{
    create_image(g, &r->color, color_format,
                 VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT, VK_IMAGE_ASPECT_COLOR_BIT);
    create_image(g, &r->depth, g->depth, VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT, VK_IMAGE_ASPECT_DEPTH_BIT);
    create_buffer(g, &r->readback, READBACK_BYTES, VK_BUFFER_USAGE_TRANSFER_DST_BIT,
                  VK_MEMORY_PROPERTY_HOST_COHERENT_BIT | VK_MEMORY_PROPERTY_HOST_CACHED_BIT);
    memset(r->readback.map, 0xa5, READBACK_BYTES);
    VkMappedMemoryRange initial = mapped(&r->readback);
    VK(vkFlushMappedMemoryRanges(g->device, 1, &initial));
    upload_scene(g, r);
    create_pass(g, r);
    r->sky_pipeline = pipeline(g->device, r, false);
    r->mesh_pipeline = pipeline(g->device, r, true);
    VkCommandPoolCreateInfo commands = {.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
        .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, .queueFamilyIndex = g->family};
    VK(vkCreateCommandPool(g->device, &commands, NULL, &r->commands));
    VkCommandBufferAllocateInfo command = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
        .commandPool = r->commands, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1};
    VK(vkAllocateCommandBuffers(g->device, &command, &r->command));
    VkFenceCreateInfo fence = {.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
    VK(vkCreateFence(g->device, &fence, NULL, &r->fence));
}

static void destroy_renderer(VkDevice device, const struct renderer *r)
{
    vkDestroyFence(device, r->fence, NULL);
    vkDestroyCommandPool(device, r->commands, NULL);
    vkDestroyPipeline(device, r->mesh_pipeline, NULL);
    vkDestroyPipeline(device, r->sky_pipeline, NULL);
    vkDestroyPipelineLayout(device, r->layout, NULL);
    vkDestroyFramebuffer(device, r->framebuffer, NULL);
    vkDestroyRenderPass(device, r->pass, NULL);
    destroy_buffer(device, &r->mesh);
    destroy_buffer(device, &r->readback);
    destroy_image(device, &r->depth);
    destroy_image(device, &r->color);
}

static void run_frame(const struct gpu *g, const struct renderer *r, uint32_t frame)
{
    VkCommandBuffer command = r->command;
    VK(vkResetCommandBuffer(command, 0));
    VkCommandBufferBeginInfo begin = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
        .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT};
    VK(vkBeginCommandBuffer(command, &begin));
    const VkClearValue clear[] = {{{{0, 0, 0, 1}}}, {.depthStencil = {1, 0}}};
    VkRenderPassBeginInfo pass = {.sType = VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO,
        .renderPass = r->pass, .framebuffer = r->framebuffer,
        .renderArea = {{0,0},{ORBIT_WIDTH, ORBIT_HEIGHT}}, .clearValueCount = 2, .pClearValues = clear};
    vkCmdBeginRenderPass(command, &pass, VK_SUBPASS_CONTENTS_INLINE);
    vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_GRAPHICS, r->sky_pipeline);
    vkCmdDraw(command, 3, 1, 0, 0);
    vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_GRAPHICS, r->mesh_pipeline);
    const VkDeviceSize offset = 0;
    vkCmdBindVertexBuffers(command, 0, 1, &r->mesh.buffer, &offset);
    vkCmdBindIndexBuffer(command, r->mesh.buffer, r->index_offset, VK_INDEX_TYPE_UINT16);
    struct mesh_push terrain = scene_terrain();
    vkCmdPushConstants(command, r->layout, VK_SHADER_STAGE_VERTEX_BIT, 0, sizeof(terrain), &terrain);
    vkCmdDrawIndexed(command, r->terrain_indices, 1, 0, 0, 0);
    struct mesh_push satellite = scene_satellite(frame);
    vkCmdPushConstants(command, r->layout, VK_SHADER_STAGE_VERTEX_BIT, 0, sizeof(satellite), &satellite);
    vkCmdDrawIndexed(command, r->index_count - r->terrain_indices, 1, r->terrain_indices, 0, 0);
    vkCmdEndRenderPass(command);

    const VkImageMemoryBarrier transfer = {.sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
        .srcAccessMask = VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT, .dstAccessMask = VK_ACCESS_TRANSFER_READ_BIT,
        .oldLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, .newLayout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
        .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
        .image = r->color.image, .subresourceRange = color_range};
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
                         0, 0, NULL, 0, NULL, 1, &transfer);
    const VkBufferImageCopy copy = {.bufferOffset = GUARD, .bufferRowLength = ROW_TEXELS,
        .imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, .imageExtent = {ORBIT_WIDTH, ORBIT_HEIGHT, 1}};
    vkCmdCopyImageToBuffer(command, r->color.image, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, r->readback.buffer, 1, &copy);
    const VkBufferMemoryBarrier host = {.sType = VK_STRUCTURE_TYPE_BUFFER_MEMORY_BARRIER,
        .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT, .dstAccessMask = VK_ACCESS_HOST_READ_BIT,
        .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
        .buffer = r->readback.buffer, .size = VK_WHOLE_SIZE};
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT,
                         0, 0, NULL, 1, &host, 0, NULL);
    VK(vkEndCommandBuffer(command));
    VK(vkResetFences(g->device, 1, &r->fence));
    VkSubmitInfo submit = {.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1,
        .pCommandBuffers = &command};
    VK(vkQueueSubmit(g->queue, 1, &submit, r->fence));
    VK(vkWaitForFences(g->device, 1, &r->fence, VK_TRUE, UINT64_C(10000000000)));
    const VkMappedMemoryRange range = mapped(&r->readback);
    VK(vkInvalidateMappedMemoryRanges(g->device, 1, &range));
}

struct stats {
    uint64_t hash;
    unsigned minimum;
    unsigned maximum;
    unsigned bright;
    unsigned dark;
    unsigned nonopaque;
    unsigned bad_guards;
};

static struct stats inspect(const uint8_t *base)
{
    struct stats s = {.hash = UINT64_C(14695981039346656037), .minimum = 255};
    for (unsigned i = 0; i < GUARD; i++) {
        s.bad_guards += base[i] != 0xa5;
        s.bad_guards += base[READBACK_BYTES - 1 - i] != 0xa5;
    }
    for (unsigned y = 0; y < ORBIT_HEIGHT; y++) {
        const uint8_t *row = base + GUARD + y * STRIDE;
        for (unsigned x = 0; x < ORBIT_WIDTH; x++) {
            const uint8_t *p = row + 4 * x;
            for (unsigned c = 0; c < 4; c++) {
                s.hash ^= p[c];
                s.hash *= UINT64_C(1099511628211);
            }
            unsigned luma = (54u * p[0] + 183u * p[1] + 19u * p[2]) >> 8;
            if (luma < s.minimum) s.minimum = luma;
            if (luma > s.maximum) s.maximum = luma;
            s.bright += luma > 170;
            s.dark += luma < 59;
            s.nonopaque += p[3] != 255;
        }
        for (unsigned x = 4 * ORBIT_WIDTH; x < STRIDE; x++) s.bad_guards += row[x] != 0xa5;
    }
    return s;
}

static bool save(const char *path, const uint8_t *pixels)
{
    FILE *file = fopen(path, "wb");
    if (!file) {
        perror(path);
        return false;
    }
    bool ok = fprintf(file, "P6\n%d %d\n255\n", ORBIT_WIDTH, ORBIT_HEIGHT) > 0;
    uint8_t rgb[ORBIT_WIDTH * 3];
    for (unsigned y = 0; y < ORBIT_HEIGHT && ok; y++) {
        for (unsigned x = 0; x < ORBIT_WIDTH; x++) memcpy(rgb + 3*x, pixels + y*STRIDE + 4*x, 3);
        ok = fwrite(rgb, 1, sizeof(rgb), file) == sizeof(rgb);
    }
    if (fclose(file) != 0) ok = false;
    if (!ok) fprintf(stderr, "Could not write %s\n", path);
    return ok;
}

static uint64_t monotonic_ns(void)
{
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) != 0) fail("Clock unavailable");
    return (uint64_t)now.tv_sec * UINT64_C(1000000000) + (uint64_t)now.tv_nsec;
}

int orbit_run(const struct orbit_options *options, orbit_present present, void *context)
{
    if (!options || options->frames == 0 || options->frames - 1 > UINT32_MAX - options->first_frame) {
        fprintf(stderr, "Frame range is empty or overflows uint32\n");
        return 2;
    }
    const char *mode = options->reference_llvmpipe ? "SOFTWARE_REFERENCE_ONLY" : "NVIDIA_NVK_HARDWARE";
    printf("mode=%s scene=orbital-dawn width=%d height=%d period=%d\n", mode, ORBIT_WIDTH, ORBIT_HEIGHT, ORBIT_PERIOD);
    struct gpu gpu = {0};
    struct renderer render = {0};
    create_gpu(&gpu, options->reference_llvmpipe);
    create_renderer(&gpu, &render);
    const uint8_t *pixels = render.readback.map + GUARD;
    uint64_t previous = 0;
    bool ok = true;
    for (uint32_t i = 0; i < options->frames; i++) {
        const uint32_t frame = options->first_frame + i;
        uint64_t start = monotonic_ns();
        run_frame(&gpu, &render, frame);
        double ms = (double)(monotonic_ns() - start) / 1000000.0;
        struct stats s = inspect(render.readback.map);
        printf("frame=%" PRIu32 " rgba_fnv1a64=%016" PRIx64 " luma_min=%u luma_max=%u bright=%u dark=%u nonopaque=%u guard_errors=%u submit_ms=%.3f\n",
               frame, s.hash, s.minimum, s.maximum, s.bright, s.dark, s.nonopaque, s.bad_guards, ms);
        ok = s.nonopaque == 0 && s.bad_guards == 0 && s.maximum > s.minimum + 110 &&
             s.bright > ORBIT_WIDTH * ORBIT_HEIGHT / 1000 && s.dark > ORBIT_WIDTH * ORBIT_HEIGHT / 20 &&
             (i == 0 || previous != s.hash);
        previous = s.hash;
        if (ok && present) ok = present(context, pixels, ORBIT_WIDTH, ORBIT_HEIGHT, STRIDE, frame);
        if (!ok) break;
    }
    if (ok && options->ppm) ok = save(options->ppm, pixels);
    destroy_renderer(gpu.device, &render);
    vkDestroyDevice(gpu.device, NULL);
    vkDestroyInstance(gpu.instance, NULL);
    printf("%s %s\n", mode, ok ? "PASS" : "FAIL");
    return ok ? 0 : 1;
}
