// Original headless GV11B compute control. See README.md.
#include <inttypes.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <vulkan/vulkan.h>
#include "tiled-layout.h"

enum { COUNT = 257, BLOCK = 128, GROUPS = (COUNT + BLOCK - 1) / BLOCK };
enum { TILED_X = (COLS + TILE - 1) / TILE, TILED_Y = (ROWS + TILE - 1) / TILE };
static const uint32_t guard = UINT32_C(0xa6f402d1);

struct vectors {
    uint32_t left[COUNT], right[COUNT], result[COUNT + 2];
};
_Static_assert(offsetof(struct vectors, right) == 4 * COUNT, "std430 right offset");
_Static_assert(offsetof(struct vectors, result) == 8 * COUNT, "std430 result offset");
_Static_assert(sizeof(struct vectors) == 4 * (3 * COUNT + 2), "std430 buffer size");

static const uint32_t code[] =
#include "vector.h"
;

static const uint32_t multiply_code[] =
#include "multiply.h"
;
static const uint32_t bias_code[] =
#include "bias.h"
;

#define VK(call) do { \
    VkResult result_ = (call); \
    if (result_ != VK_SUCCESS) { \
        fprintf(stderr, "%s failed (VkResult %d)\n", #call, result_); \
        exit(EXIT_FAILURE); \
    } \
} while (0)

static void fail(const char *message)
{
    fprintf(stderr, "%s\n", message);
    exit(EXIT_FAILURE);
}

static void *array(size_t count, size_t bytes)
{
    void *p = calloc(count ? count : 1, bytes);
    if (!p)
        fail("allocation failed");
    return p;
}

static uint32_t compute_queue(VkPhysicalDevice physical)
{
    uint32_t count = 0;
    vkGetPhysicalDeviceQueueFamilyProperties(physical, &count, NULL);
    VkQueueFamilyProperties *families = array(count, sizeof(*families));
    vkGetPhysicalDeviceQueueFamilyProperties(physical, &count, families);
    uint32_t index = UINT32_MAX;
    for (uint32_t i = 0; i < count; ++i) {
        if (families[i].queueCount && (families[i].queueFlags & VK_QUEUE_COMPUTE_BIT)) {
            index = i;
            break;
        }
    }
    free(families);
    return index;
}

static VkPhysicalDevice select_gpu(VkInstance instance, uint32_t *family, bool tiled)
{
    uint32_t count = 0;
    VK(vkEnumeratePhysicalDevices(instance, &count, NULL));
    VkPhysicalDevice *devices = array(count, sizeof(*devices));
    VK(vkEnumeratePhysicalDevices(instance, &count, devices));

    VkPhysicalDevice selected = VK_NULL_HANDLE;
    for (uint32_t i = 0; i < count; ++i) {
        VkPhysicalDeviceProperties p;
        vkGetPhysicalDeviceProperties(devices[i], &p);
        if (p.apiVersion < VK_API_VERSION_1_2 || p.vendorID != 0x10de ||
            p.deviceType != VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU ||
            !strstr(p.deviceName, "GV11B"))
            continue;

        VkPhysicalDeviceDriverProperties driver = {
            .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES,
        };
        VkPhysicalDeviceProperties2 properties = {
            .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, .pNext = &driver,
        };
        vkGetPhysicalDeviceProperties2(devices[i], &properties);
        if (driver.driverID != VK_DRIVER_ID_MESA_NVK)
            continue;
        const VkPhysicalDeviceLimits *limits = &p.limits;
        if (limits->maxComputeWorkGroupInvocations < (tiled ? TILE * TILE : BLOCK) ||
            limits->maxComputeWorkGroupSize[0] < (tiled ? TILE : BLOCK) ||
            limits->maxComputeWorkGroupCount[0] < (tiled ? TILED_X : GROUPS) ||
            (tiled && (limits->maxComputeWorkGroupSize[1] < TILE ||
                       limits->maxComputeWorkGroupCount[1] < TILED_Y ||
                       limits->maxComputeSharedMemorySize < 2 * TILE * TILE * sizeof(int32_t))) ||
            limits->maxStorageBufferRange < (tiled ? TILED_WORDS * sizeof(int32_t) : sizeof(struct vectors)))
            continue;
        *family = compute_queue(devices[i]);
        if (*family == UINT32_MAX)
            continue;

        printf("device=\"%s\" vendor=%#06x device=%#06x driver=\"%s\" info=\"%s\" "
               "driver_id=%u compute_queue_family=%u\n",
               p.deviceName, p.vendorID, p.deviceID, driver.driverName, driver.driverInfo,
               (unsigned)driver.driverID, *family);
        selected = devices[i];
        break;
    }
    free(devices);
    if (!selected)
        fail("HARDWARE: no GV11B Mesa NVK device with a usable compute queue");
    return selected;
}

static uint32_t host_type(VkPhysicalDevice physical, uint32_t allowed)
{
    VkPhysicalDeviceMemoryProperties memory;
    vkGetPhysicalDeviceMemoryProperties(physical, &memory);
    uint32_t chosen = UINT32_MAX;
    for (uint32_t i = 0; i < memory.memoryTypeCount; ++i) {
        VkMemoryPropertyFlags flags = memory.memoryTypes[i].propertyFlags;
        if (!(allowed & (UINT32_C(1) << i)) || !(flags & VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT))
            continue;
        chosen = i;
        if (flags & VK_MEMORY_PROPERTY_HOST_COHERENT_BIT)
            break;
    }
    if (chosen == UINT32_MAX)
        fail("no host-visible Vulkan storage-buffer memory type");
    printf("storage_memory_type=%u flags=%#x\n", chosen, memory.memoryTypes[chosen].propertyFlags);
    return chosen;
}

static uint32_t left_value(uint32_t i)
{
    return UINT32_C(0x9e3779b9) * (i + 1);
}

static uint32_t right_value(uint32_t i)
{
    return UINT32_C(0xa536bc81) ^ (i * UINT32_C(19937));
}

static bool verify(const struct vectors *data)
{
    if (data->result[0] != guard || data->result[COUNT + 1] != guard) {
        fprintf(stderr, "output guards changed: %08" PRIx32 " %08" PRIx32 "\n",
                data->result[0], data->result[COUNT + 1]);
        return false;
    }
    for (uint32_t i = 0; i < COUNT; ++i) {
        uint32_t left = left_value(i), right = right_value(i);
        if (data->left[i] != left || data->right[i] != right) {
            fprintf(stderr, "input changed at index %" PRIu32 "\n", i);
            return false;
        }
        uint32_t expected = left + right;
        if (data->result[i + 1] != expected) {
            fprintf(stderr, "index %" PRIu32 " expected %08" PRIx32 ", read %08" PRIx32 "\n",
                    i, expected, data->result[i + 1]);
            return false;
        }
    }
    return true;
}

static void init_vectors(struct vectors *data)
{
    for (uint32_t i = 0; i < COUNT; ++i) {
        data->left[i] = left_value(i);
        data->right[i] = right_value(i);
    }
    for (size_t i = 0; i < COUNT + 2; ++i)
        data->result[i] = guard;
}

static void init_matrix(int32_t *data)
{
    for (int i = 0; i < TILED_WORDS; ++i)
        data[i] = 0x4a800000 + i;
    for (int r = 0; r < ROWS; ++r)
        for (int k = 0; k < INNER; ++k)
            data[A_OFFSET + r * LDA + k] = (r * 7 + k * 3 + 2) % 13 - 6;
    for (int k = 0; k < INNER; ++k)
        for (int c = 0; c < COLS; ++c)
            data[B_OFFSET + k * LDB + c] = (k * 5 + c * 11 + 1) % 17 - 8;
    for (int c = 0; c < COLS; ++c)
        data[BIAS_OFFSET + c] = (c * 3 + 4) % 19 - 9;
}

static bool verify_matrix(const int32_t *got)
{
    int32_t expected[TILED_WORDS];
    init_matrix(expected);
    int64_t weighted = 0;
    for (int r = 0; r < ROWS; ++r) {
        for (int c = 0; c < COLS; ++c) {
            int32_t sum = 0;
            for (int k = 0; k < INNER; ++k)
                sum += expected[A_OFFSET + r * LDA + k] * expected[B_OFFSET + k * LDB + c];
            int i = r * LDC + c;
            expected[PRODUCT_OFFSET + i] = sum;
            expected[RESULT_OFFSET + i] = sum + expected[BIAS_OFFSET + c];
            weighted += (int64_t)(r * COLS + c + 1) * got[RESULT_OFFSET + i];
        }
    }
    for (int i = 0; i < TILED_WORDS; ++i) {
        if (got[i] != expected[i]) {
            fprintf(stderr, "FAIL word=%d got=%" PRId32 " expected=%" PRId32 "\n", i, got[i], expected[i]);
            return false;
        }
    }
    printf("outputs=%d weighted_sum=%" PRId64 " first=%" PRId32 " last=%" PRId32
           " inputs_padding_guards=pass\n", ROWS * COLS, weighted, got[RESULT_OFFSET],
           got[RESULT_OFFSET + (ROWS - 1) * LDC + COLS - 1]);
    return true;
}

static VkPipeline create_pipeline(VkDevice device, VkPipelineLayout pipeline_layout,
                                  const uint32_t *spirv, size_t bytes)
{
    VkShaderModule shader;
    VkShaderModuleCreateInfo shader_info = {
        .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, .codeSize = bytes, .pCode = spirv,
    };
    VK(vkCreateShaderModule(device, &shader_info, NULL, &shader));
    VkPipeline pipeline;
    VkComputePipelineCreateInfo pipeline_info = {
        .sType = VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
        .stage = {.sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
                  .stage = VK_SHADER_STAGE_COMPUTE_BIT, .module = shader, .pName = "main"},
        .layout = pipeline_layout,
    };
    VK(vkCreateComputePipelines(device, VK_NULL_HANDLE, 1, &pipeline_info, NULL, &pipeline));
    vkDestroyShaderModule(device, shader, NULL);
    return pipeline;
}

static bool run_compute(VkPhysicalDevice physical, VkDevice device, uint32_t family, bool tiled)
{
    VkDeviceSize bytes = tiled ? TILED_WORDS * sizeof(int32_t) : sizeof(struct vectors);
    VkBuffer buffer;
    VkBufferCreateInfo buffer_info = {
        .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = bytes,
        .usage = VK_BUFFER_USAGE_STORAGE_BUFFER_BIT, .sharingMode = VK_SHARING_MODE_EXCLUSIVE,
    };
    VK(vkCreateBuffer(device, &buffer_info, NULL, &buffer));
    VkMemoryRequirements req;
    vkGetBufferMemoryRequirements(device, buffer, &req);
    VkDeviceMemory memory;
    VkMemoryAllocateInfo alloc = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = req.size,
        .memoryTypeIndex = host_type(physical, req.memoryTypeBits),
    };
    VK(vkAllocateMemory(device, &alloc, NULL, &memory));
    VK(vkBindBufferMemory(device, buffer, memory, 0));

    void *mapped;
    VK(vkMapMemory(device, memory, 0, VK_WHOLE_SIZE, 0, &mapped));
    if (tiled)
        init_matrix(mapped);
    else
        init_vectors(mapped);
    VkMappedMemoryRange range = {
        .sType = VK_STRUCTURE_TYPE_MAPPED_MEMORY_RANGE, .memory = memory, .size = VK_WHOLE_SIZE,
    };
    VK(vkFlushMappedMemoryRanges(device, 1, &range));

    VkDescriptorSetLayout layout;
    VkDescriptorSetLayoutBinding binding = {
        .binding = 0, .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
        .descriptorCount = 1, .stageFlags = VK_SHADER_STAGE_COMPUTE_BIT,
    };
    VkDescriptorSetLayoutCreateInfo layout_info = {
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
        .bindingCount = 1, .pBindings = &binding,
    };
    VK(vkCreateDescriptorSetLayout(device, &layout_info, NULL, &layout));
    VkDescriptorPool pool;
    VkDescriptorPoolSize pool_size = {.type = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .descriptorCount = 1};
    VkDescriptorPoolCreateInfo pool_info = {
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
        .maxSets = 1, .poolSizeCount = 1, .pPoolSizes = &pool_size,
    };
    VK(vkCreateDescriptorPool(device, &pool_info, NULL, &pool));
    VkDescriptorSet set;
    VkDescriptorSetAllocateInfo set_info = {
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
        .descriptorPool = pool, .descriptorSetCount = 1, .pSetLayouts = &layout,
    };
    VK(vkAllocateDescriptorSets(device, &set_info, &set));
    VkDescriptorBufferInfo descriptor = {.buffer = buffer, .range = bytes};
    VkWriteDescriptorSet update = {
        .sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstSet = set,
        .descriptorCount = 1, .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
        .pBufferInfo = &descriptor,
    };
    vkUpdateDescriptorSets(device, 1, &update, 0, NULL);

    VkPipelineLayout pipeline_layout;
    VkPipelineLayoutCreateInfo pipeline_layout_info = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
        .setLayoutCount = 1, .pSetLayouts = &layout,
    };
    VK(vkCreatePipelineLayout(device, &pipeline_layout_info, NULL, &pipeline_layout));
    VkPipeline pipeline = tiled ? create_pipeline(device, pipeline_layout, multiply_code, sizeof(multiply_code))
                                : create_pipeline(device, pipeline_layout, code, sizeof(code));
    VkPipeline bias = tiled ? create_pipeline(device, pipeline_layout, bias_code, sizeof(bias_code))
                            : VK_NULL_HANDLE;

    VkCommandPool commands;
    VkCommandPoolCreateInfo commands_info = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .queueFamilyIndex = family,
    };
    VK(vkCreateCommandPool(device, &commands_info, NULL, &commands));
    VkCommandBuffer cmd;
    VkCommandBufferAllocateInfo cmd_info = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = commands,
        .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1,
    };
    VK(vkAllocateCommandBuffers(device, &cmd_info, &cmd));
    VkCommandBufferBeginInfo begin = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
        .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
    };
    VK(vkBeginCommandBuffer(cmd, &begin));
    // Queue submission orders the flushed host writes before the dispatch.
    vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pipeline);
    vkCmdBindDescriptorSets(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pipeline_layout,
                           0, 1, &set, 0, NULL);
    if (tiled) {
        vkCmdDispatch(cmd, TILED_X, TILED_Y, 1);
        VkMemoryBarrier to_bias = {
            .sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER,
            .srcAccessMask = VK_ACCESS_SHADER_WRITE_BIT, .dstAccessMask = VK_ACCESS_SHADER_READ_BIT,
        };
        vkCmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
                             0, 1, &to_bias, 0, NULL, 0, NULL);
        vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, bias);
        vkCmdDispatch(cmd, TILED_X, TILED_Y, 1);
    } else {
        vkCmdDispatch(cmd, GROUPS, 1, 1);
    }
    VkMemoryBarrier to_host = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        .srcAccessMask = VK_ACCESS_SHADER_WRITE_BIT, .dstAccessMask = VK_ACCESS_HOST_READ_BIT,
    };
    vkCmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_HOST_BIT,
                         0, 1, &to_host, 0, NULL, 0, NULL);
    VK(vkEndCommandBuffer(cmd));

    VkFence fence;
    VkFenceCreateInfo fence_info = {.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
    VK(vkCreateFence(device, &fence_info, NULL, &fence));
    VkSubmitInfo submit = {
        .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cmd,
    };
    VkQueue queue;
    vkGetDeviceQueue(device, family, 0, &queue);
    if (tiled)
        printf("dispatches=2 groups=%dx%d local_size=%dx%d product=%dx%d inner=%d\n",
               TILED_X, TILED_Y, TILE, TILE, ROWS, COLS, INNER);
    else
        printf("dispatch groups=%d local_size=%d elements=%d\n", GROUPS, BLOCK, COUNT);
    VK(vkQueueSubmit(queue, 1, &submit, fence));
    VK(vkWaitForFences(device, 1, &fence, VK_TRUE, UINT64_C(10000000000)));
    VK(vkInvalidateMappedMemoryRanges(device, 1, &range));
    bool ok = tiled ? verify_matrix(mapped) : verify(mapped);

    vkDestroyFence(device, fence, NULL);
    vkDestroyCommandPool(device, commands, NULL);
    if (bias) vkDestroyPipeline(device, bias, NULL);
    vkDestroyPipeline(device, pipeline, NULL);
    vkDestroyPipelineLayout(device, pipeline_layout, NULL);
    vkDestroyDescriptorPool(device, pool, NULL);
    vkDestroyDescriptorSetLayout(device, layout, NULL);
    vkUnmapMemory(device, memory);
    vkDestroyBuffer(device, buffer, NULL);
    vkFreeMemory(device, memory, NULL);
    return ok;
}

int main(int argc, char **argv)
{
    bool tiled = argc == 2 && strcmp(argv[1], "--tiled") == 0;
    if (argc != 1 && !tiled) {
        if (argc == 2 && strcmp(argv[1], "--help") == 0) {
            puts("usage: nvk-compute [--tiled]");
            return EXIT_SUCCESS;
        }
        fputs("usage: nvk-compute [--tiled]\n", stderr);
        return 2;
    }
    setvbuf(stdout, NULL, _IOLBF, 0);
    VkApplicationInfo app = {
        .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO, .pApplicationName = "nvk-compute",
        .apiVersion = VK_API_VERSION_1_2,
    };
    VkInstanceCreateInfo instance_info = {
        .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app,
    };
    VkInstance instance;
    VK(vkCreateInstance(&instance_info, NULL, &instance));
    uint32_t family;
    VkPhysicalDevice physical = select_gpu(instance, &family, tiled);
    const float priority = 1.0f;
    VkDeviceQueueCreateInfo queue_info = {
        .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, .queueFamilyIndex = family,
        .queueCount = 1, .pQueuePriorities = &priority,
    };
    VkDeviceCreateInfo device_info = {
        .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
        .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue_info,
    };
    VkDevice device;
    VK(vkCreateDevice(physical, &device_info, NULL, &device));
    bool ok = run_compute(physical, device, family, tiled);
    vkDestroyDevice(device, NULL);
    vkDestroyInstance(instance, NULL);
    if (ok && tiled)
        puts("NVK_COMPUTE_HARDWARE PASS tiled product=37x43 inner=29 tile=16x16 dispatches=2");
    else if (ok)
        printf("NVK_COMPUTE_HARDWARE PASS vector_add=%d block=%d groups=%d guard_words=2\n",
               COUNT, BLOCK, GROUPS);
    return ok ? EXIT_SUCCESS : EXIT_FAILURE;
}
