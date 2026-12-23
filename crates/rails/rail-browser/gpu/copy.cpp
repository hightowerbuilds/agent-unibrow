// The standalone probe samples two pixels. Renderer copies only sample on explicit test requests.
// All access to the borrowed image, including the GPU work, ends before return.
#include "interop.hpp"
#include <cstring>
#include <memory>
#include <poll.h>
#include <sys/stat.h>

namespace {
using namespace probe;
struct Capture {
    Device gpu;
    VkCommandPool pool{};
    VkCommandBuffer commands{};
    VkFence done{};
    VkBuffer pixels{};
    VkDeviceMemory host{};
    ~Capture() {
        if (done)
            vkDestroyFence(gpu.device, done, nullptr);
        if (pool)
            vkDestroyCommandPool(gpu.device, pool, nullptr);
        if (pixels)
            vkDestroyBuffer(gpu.device, pixels, nullptr);
        if (host)
            vkFreeMemory(gpu.device, host, nullptr);
    }

    VkDeviceMemory allocate(const VkMemoryRequirements &requirements, VkMemoryPropertyFlags flags) {
        VkPhysicalDeviceMemoryProperties memory;
        vkGetPhysicalDeviceMemoryProperties(gpu.physical, &memory);
        for (uint32_t i = 0; i < memory.memoryTypeCount; i++) {
            if (!(requirements.memoryTypeBits & (1u << i)) ||
                (memory.memoryTypes[i].propertyFlags & flags) != flags)
                continue;
            VkMemoryAllocateInfo alloc{VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, nullptr, requirements.size, i};
            VkDeviceMemory result;
            check(vkAllocateMemory(gpu.device, &alloc, nullptr, &result), "allocate probe memory");
            return result;
        }
        throw std::runtime_error("missing matching memory type");
    }

    void init(const char *adapter) {
        gpu.open(adapter);
        init_commands(true);
    }

    void init_commands(bool sample) {
        VkFenceCreateInfo fence{VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
        check(vkCreateFence(gpu.device, &fence, nullptr, &done), "create completion fence");
        VkCommandPoolCreateInfo info{VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
        info.queueFamilyIndex = gpu.family;
        check(vkCreateCommandPool(gpu.device, &info, nullptr, &pool), "create command pool");
        VkCommandBufferAllocateInfo cmd{VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, nullptr, pool,
                                        VK_COMMAND_BUFFER_LEVEL_PRIMARY, 1};
        check(vkAllocateCommandBuffers(gpu.device, &cmd, &commands), "allocate commands");
        if (!sample)
            return;
        VkBufferCreateInfo buf{VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO};
        buf.size = 8;
        buf.usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT;
        check(vkCreateBuffer(gpu.device, &buf, nullptr, &pixels), "create sample buffer");
        VkMemoryRequirements req;
        vkGetBufferMemoryRequirements(gpu.device, pixels, &req);
        host = allocate(req, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
        check(vkBindBufferMemory(gpu.device, pixels, host, 0), "bind sample buffer");
    }

    void transition(VkImage image, VkImageLayout from, VkImageLayout to, VkAccessFlags before,
                    VkAccessFlags after, uint32_t src = VK_QUEUE_FAMILY_IGNORED,
                    uint32_t dst = VK_QUEUE_FAMILY_IGNORED) {
        VkImageMemoryBarrier barrier{VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER};
        barrier.image = image;
        barrier.oldLayout = from;
        barrier.newLayout = to;
        barrier.srcQueueFamilyIndex = src;
        barrier.dstQueueFamilyIndex = dst;
        barrier.srcAccessMask = before;
        barrier.dstAccessMask = after;
        barrier.subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
        vkCmdPipelineBarrier(commands, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                             0, 0, nullptr, 0, nullptr, 1, &barrier);
    }

    void copy(int fd, uint32_t w, uint32_t h, uint32_t stride, uint8_t *result,
              VkImage owned = VK_NULL_HANDLE, bool synthetic = false) {
        if (!synthetic) {
            // This first probe accepts only a single linear plane at offset zero.
            struct stat st{};
            if (fstat(fd, &st) != 0 || st.st_size < int64_t(stride) * h)
                throw std::runtime_error("short DMA-BUF");
            pollfd ready{fd, POLLIN, 0};
            if (poll(&ready, 1, 100) != 1 || !(ready.revents & POLLIN))
                throw std::runtime_error("producer fence unavailable");
        }
        auto d = gpu.device;
        check(vkResetCommandPool(d, pool, 0), "reset commands");
        Image src(d), dst(d);
        if (!synthetic)
            src.import_buffer(gpu, fd, w, h, 0, {{0, 0, stride, 0, 0}});
        if (!owned) {
            VkImageCreateInfo info{VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO};
            info.imageType = VK_IMAGE_TYPE_2D;
            info.format = format;
            info.extent = {w, h, 1};
            info.mipLevels = info.arrayLayers = 1;
            info.samples = VK_SAMPLE_COUNT_1_BIT;
            info.tiling = VK_IMAGE_TILING_OPTIMAL;
            info.usage = VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT |
                         VK_IMAGE_USAGE_SAMPLED_BIT;
            check(vkCreateImage(d, &info, nullptr, &dst.image), "create owned texture");
            VkMemoryRequirements req;
            vkGetImageMemoryRequirements(d, dst.image, &req);
            dst.memory = allocate(req, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT);
            check(vkBindImageMemory(d, dst.image, dst.memory, 0), "bind owned texture");
            owned = dst.image;
        }
        VkCommandBufferBeginInfo begin{VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
        begin.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
        check(vkBeginCommandBuffer(commands, &begin), "begin commands");
        constexpr auto read = VK_ACCESS_TRANSFER_READ_BIT;
        constexpr auto write = VK_ACCESS_TRANSFER_WRITE_BIT;
        constexpr auto source = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL;
        constexpr auto target = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
        constexpr auto foreign = VK_QUEUE_FAMILY_FOREIGN_EXT;
        transition(owned, VK_IMAGE_LAYOUT_UNDEFINED, target, 0, write);
        if (synthetic) {
            VkClearColorValue red{{1.f, 0.f, 0.f, 1.f}};
            VkImageSubresourceRange range{VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
            vkCmdClearColorImage(commands, owned, target, &red, 1, &range);
        } else {
            transition(src.image, VK_IMAGE_LAYOUT_GENERAL, source, 0, read, foreign, gpu.family);

            VkImageCopy region{};
            region.srcSubresource = region.dstSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
            region.extent = {w, h, 1};
            vkCmdCopyImage(commands, src.image, source, owned, target, 1, &region);
            transition(src.image, source, VK_IMAGE_LAYOUT_GENERAL, read, 0, gpu.family, foreign);
        }
        if (!result) {
            transition(owned, target, VK_IMAGE_LAYOUT_GENERAL, write, VK_ACCESS_SHADER_READ_BIT);
        } else {
            transition(owned, target, source, write, read);
            // Use two different rows well below the origin to detect stride mistakes.
            VkBufferImageCopy samples[2]{};
            for (int i = 0; i < 2; i++) {
                samples[i].bufferOffset = 4 * i;
                samples[i].imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
                samples[i].imageOffset = {int32_t((1 + 2 * i) * w / 4), int32_t((1 + 2 * i) * h / 4), 0};
                if (!dst.image)
                    samples[i].imageOffset = {0, 0, 0};
                samples[i].imageExtent = {1, 1, 1};
            }
            vkCmdCopyImageToBuffer(commands, owned, source, pixels, dst.image ? 2 : 1, samples);
            transition(owned, source, VK_IMAGE_LAYOUT_GENERAL, read | write, VK_ACCESS_SHADER_READ_BIT);
            VkMemoryBarrier host_read{VK_STRUCTURE_TYPE_MEMORY_BARRIER, nullptr, write,
                                      VK_ACCESS_HOST_READ_BIT};
            vkCmdPipelineBarrier(commands, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT, 0, 1,
                                 &host_read, 0, nullptr, 0, nullptr);
        }
        check(vkEndCommandBuffer(commands), "end commands");
        VkSubmitInfo submit{VK_STRUCTURE_TYPE_SUBMIT_INFO};
        submit.commandBufferCount = 1;
        submit.pCommandBuffers = &commands;
        check(vkResetFences(d, 1, &done), "reset copy fence");
        check(vkQueueSubmit(gpu.queue, 1, &submit, done), "submit copy");
        // A timeout cannot return a DMA-BUF to Chromium while the queue still reads it.
        auto status = vkWaitForFences(d, 1, &done, VK_TRUE, UINT64_MAX);
        if (status != VK_SUCCESS && status != VK_ERROR_DEVICE_LOST)
            std::abort();
        check(status, "finish copy");
        if (!result)
            return;
        void *mapped = nullptr;
        check(vkMapMemory(d, host, 0, 8, 0, &mapped), "map sample buffer");
        std::memcpy(result, mapped, dst.image ? 8 : 4);
        vkUnmapMemory(d, host);
    }
};
} // namespace

extern "C" void *probe_open(const char *name) noexcept {
    try {
        auto p = std::make_unique<Capture>();
        p->init(name);
        return p.release();
    } catch (const std::exception &e) {
        std::fprintf(stderr, "GPU setup failed: %s\n", e.what());
        return nullptr;
    }
}
extern "C" void probe_close(void *ptr) noexcept { delete static_cast<Capture *>(ptr); }
extern "C" int probe_copy(void *ptr, int fd, uint32_t width, uint32_t height, uint32_t stride,
                          uint8_t *result) noexcept {
    try {
        static_cast<Capture *>(ptr)->copy(fd, width, height, stride, result);
        return 1;
    } catch (const std::exception &e) {
        std::fprintf(stderr, "GPU copy failed: %s\n", e.what());
        return 0;
    }
}

// Handles are borrowed under Blade's queue lock for exactly one synchronous submission.
extern "C" int render_copy(VkPhysicalDevice physical, VkDevice device, VkQueue queue, uint32_t family,
                           VkImage image, int fd, uint32_t width, uint32_t height, uint32_t stride,
                           uint8_t *marker, bool synthetic) noexcept {
    try {
        Capture c;
        c.gpu.physical = physical;
        c.gpu.device = device;
        c.gpu.queue = queue;
        c.gpu.family = family;
        c.init_commands(marker != nullptr);
        c.copy(fd, width, height, stride, marker, image, synthetic);
        return 1;
    } catch (const std::exception &e) {
        std::fprintf(stderr, "Renderer copy failed: %s\n", e.what());
        return 0;
    }
}
