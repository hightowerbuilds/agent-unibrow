// Linux-only diagnostic helpers. No global device and no ownership of producer fds.
#pragma once
#include <cstdint>
#include <cstdio>
#include <fcntl.h>
#include <stdexcept>
#include <string>
#include <unistd.h>
#include <vector>
#include <vulkan/vulkan.h>

namespace probe {
constexpr auto format = VK_FORMAT_B8G8R8A8_UNORM;
constexpr auto handle = VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT;
inline void check(VkResult result, const char *what) {
    if (result != VK_SUCCESS)
        throw std::runtime_error(std::string(what) + " failed (" + std::to_string(result) + ")");
}

struct Fd {
    int value;
    explicit Fd(int fd) : value(fd) {
        if (fd < 0)
            throw std::runtime_error("buffer or device unavailable");
    }
    ~Fd() {
        if (value >= 0)
            close(value);
    }
    Fd(const Fd &) = delete;
    Fd &operator=(const Fd &) = delete;
};

struct Device {
    VkInstance instance{};
    VkPhysicalDevice physical{};
    VkDevice device{};
    VkQueue queue{};
    uint32_t family{};
    int64_t minor = -1;
    std::string name;
    Device() = default;
    Device(const Device &) = delete;
    Device &operator=(const Device &) = delete;
    ~Device() {
        if (instance && device) // A borrowed Blade device has no owned instance.
            vkDestroyDevice(device, nullptr);
        if (instance)
            vkDestroyInstance(instance, nullptr);
    }
    void open(const std::string &match) {
        VkApplicationInfo app{VK_STRUCTURE_TYPE_APPLICATION_INFO};
        app.apiVersion = VK_API_VERSION_1_2;
        VkInstanceCreateInfo ic{VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO};
        ic.pApplicationInfo = &app;
        check(vkCreateInstance(&ic, nullptr, &instance), "create Vulkan instance");
        uint32_t count = 0;
        check(vkEnumeratePhysicalDevices(instance, &count, nullptr), "count adapters");
        std::vector<VkPhysicalDevice> adapters(count);
        check(vkEnumeratePhysicalDevices(instance, &count, adapters.data()), "enumerate adapters");
        for (auto p : adapters) {
            VkPhysicalDeviceDrmPropertiesEXT drm{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRM_PROPERTIES_EXT};
            VkPhysicalDeviceProperties2 props{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, &drm};
            vkGetPhysicalDeviceProperties2(p, &props);
            std::string candidate = props.properties.deviceName;
            if (!drm.hasRender || candidate.find(match) == std::string::npos)
                continue;
            if (physical)
                throw std::runtime_error("ambiguous GPU selector");
            physical = p;
            name = candidate;
            minor = drm.renderMinor;
        }
        if (!physical)
            throw std::runtime_error("no matching DRM device");
        vkGetPhysicalDeviceQueueFamilyProperties(physical, &count, nullptr);
        std::vector<VkQueueFamilyProperties> families(count);
        vkGetPhysicalDeviceQueueFamilyProperties(physical, &count, families.data());
        while (family < count && !(families[family].queueFlags & VK_QUEUE_GRAPHICS_BIT))
            family++;
        if (family == count)
            throw std::runtime_error("no graphics queue");
        float priority = 1;
        VkDeviceQueueCreateInfo q{VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO};
        q.queueFamilyIndex = family;
        q.queueCount = 1;
        q.pQueuePriorities = &priority;
        const char *exts[] = {"VK_KHR_external_memory_fd", "VK_EXT_external_memory_dma_buf",
                              "VK_EXT_image_drm_format_modifier", "VK_EXT_queue_family_foreign"};
        VkDeviceCreateInfo dc{VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO};
        dc.queueCreateInfoCount = 1;
        dc.pQueueCreateInfos = &q;
        dc.enabledExtensionCount = sizeof(exts) / sizeof(exts[0]);
        dc.ppEnabledExtensionNames = exts;
        check(vkCreateDevice(physical, &dc, nullptr, &device), "enable DMA-BUF extensions");
        vkGetDeviceQueue(device, family, 0, &queue);
    }

    std::vector<VkDrmFormatModifierPropertiesEXT> modifiers() const {
        VkDrmFormatModifierPropertiesListEXT list{VK_STRUCTURE_TYPE_DRM_FORMAT_MODIFIER_PROPERTIES_LIST_EXT};
        VkFormatProperties2 f{VK_STRUCTURE_TYPE_FORMAT_PROPERTIES_2, &list};
        vkGetPhysicalDeviceFormatProperties2(physical, format, &f);
        std::vector<VkDrmFormatModifierPropertiesEXT> mods(list.drmFormatModifierCount);
        list.pDrmFormatModifierProperties = mods.data();
        vkGetPhysicalDeviceFormatProperties2(physical, format, &f);
        return mods;
    }

    bool importable(const VkDrmFormatModifierPropertiesEXT &mod) const {
        if (!(mod.drmFormatModifierTilingFeatures & VK_FORMAT_FEATURE_TRANSFER_SRC_BIT))
            return false;
        VkPhysicalDeviceExternalImageFormatInfo external{
            VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTERNAL_IMAGE_FORMAT_INFO, nullptr, handle};
        VkPhysicalDeviceImageDrmFormatModifierInfoEXT layout{
            VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_IMAGE_DRM_FORMAT_MODIFIER_INFO_EXT, &external,
            mod.drmFormatModifier, VK_SHARING_MODE_EXCLUSIVE};
        VkPhysicalDeviceImageFormatInfo2 in{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_IMAGE_FORMAT_INFO_2,
                                            &layout,
                                            format,
                                            VK_IMAGE_TYPE_2D,
                                            VK_IMAGE_TILING_DRM_FORMAT_MODIFIER_EXT,
                                            VK_IMAGE_USAGE_TRANSFER_SRC_BIT};
        VkExternalImageFormatProperties ext{VK_STRUCTURE_TYPE_EXTERNAL_IMAGE_FORMAT_PROPERTIES};
        VkImageFormatProperties2 out{VK_STRUCTURE_TYPE_IMAGE_FORMAT_PROPERTIES_2, &ext};
        return vkGetPhysicalDeviceImageFormatProperties2(physical, &in, &out) == VK_SUCCESS &&
               (ext.externalMemoryProperties.externalMemoryFeatures &
                VK_EXTERNAL_MEMORY_FEATURE_IMPORTABLE_BIT);
    }
};

struct Image {
    VkDevice d;
    VkImage image{};
    VkDeviceMemory memory{};
    explicit Image(VkDevice device) : d(device) {}
    Image(const Image &) = delete;
    Image &operator=(const Image &) = delete;
    ~Image() {
        if (image)
            vkDestroyImage(d, image, nullptr);
        if (memory)
            vkFreeMemory(d, memory, nullptr);
    }
    void import_buffer(const Device &gpu, int fd, uint32_t width, uint32_t height, uint64_t modifier,
                       const std::vector<VkSubresourceLayout> &planes) {
        bool compatible = false;
        for (auto m : gpu.modifiers()) {
            if (m.drmFormatModifier == modifier && m.drmFormatModifierPlaneCount == planes.size() &&
                gpu.importable(m))
                compatible = true;
        }
        if (!compatible)
            throw std::runtime_error("unsupported modifier or plane count");
        VkImageDrmFormatModifierExplicitCreateInfoEXT layout{
            VK_STRUCTURE_TYPE_IMAGE_DRM_FORMAT_MODIFIER_EXPLICIT_CREATE_INFO_EXT, nullptr, modifier,
            uint32_t(planes.size()), planes.data()};
        VkExternalMemoryImageCreateInfo external{VK_STRUCTURE_TYPE_EXTERNAL_MEMORY_IMAGE_CREATE_INFO, &layout,
                                                 handle};
        VkImageCreateInfo img{VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, &external};
        img.imageType = VK_IMAGE_TYPE_2D;
        img.format = format;
        img.extent = {width, height, 1};
        img.mipLevels = 1;
        img.arrayLayers = 1;
        img.samples = VK_SAMPLE_COUNT_1_BIT;
        img.tiling = VK_IMAGE_TILING_DRM_FORMAT_MODIFIER_EXT;
        img.usage = VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
        check(vkCreateImage(d, &img, nullptr, &image), "create import image");
        VkMemoryRequirements req;
        vkGetImageMemoryRequirements(d, image, &req);
        VkMemoryFdPropertiesKHR props{VK_STRUCTURE_TYPE_MEMORY_FD_PROPERTIES_KHR};
        auto fdprops = (PFN_vkGetMemoryFdPropertiesKHR)vkGetDeviceProcAddr(d, "vkGetMemoryFdPropertiesKHR");
        if (!fdprops)
            throw std::runtime_error("missing external memory entry point");
        check(fdprops(d, handle, fd, &props), "query fd memory properties");
        uint32_t types = props.memoryTypeBits & req.memoryTypeBits;
        if (!types)
            throw std::runtime_error("no compatible DMA-BUF memory type");
        Fd copy(fcntl(fd, F_DUPFD_CLOEXEC, 0));
        VkMemoryDedicatedAllocateInfo dedicated{VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO, nullptr,
                                                image};
        VkImportMemoryFdInfoKHR import{VK_STRUCTURE_TYPE_IMPORT_MEMORY_FD_INFO_KHR, &dedicated, handle,
                                       copy.value};
        VkMemoryAllocateInfo alloc{VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, &import, req.size,
                                   unsigned(__builtin_ctz(types))};
        check(vkAllocateMemory(d, &alloc, nullptr, &memory), "import DMA-BUF");
        copy.value = -1; // Vulkan consumes only the duplicate, and only on success.
        check(vkBindImageMemory(d, image, memory, 0), "bind image memory");
    }
};
} // namespace probe
