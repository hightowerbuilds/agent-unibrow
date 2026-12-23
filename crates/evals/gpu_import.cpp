// Allocate on the same DRM node as the consumer. A binding check only.
#include "../rails/rail-browser/gpu/interop.hpp"
#include <gbm.h>
#include <memory>
#include <sys/stat.h>

int main(int argc, char **argv) try {
    if (argc != 2)
        return 2;
    probe::Device gpu;
    gpu.open(argv[1]);
    auto path = "/dev/dri/renderD" + std::to_string(gpu.minor);
    probe::Fd fd(open(path.c_str(), O_RDWR | O_CLOEXEC));
    std::unique_ptr<gbm_device, decltype(&gbm_device_destroy)> gbm(gbm_create_device(fd.value),
                                                                   gbm_device_destroy);
    if (!gbm)
        throw std::runtime_error("no GBM device");
    std::vector<uint64_t> choices;
    for (auto m : gpu.modifiers())
        if (gpu.importable(m))
            choices.push_back(m.drmFormatModifier);
    if (choices.empty())
        throw std::runtime_error("no transfer source modifiers");
    std::unique_ptr<gbm_bo, decltype(&gbm_bo_destroy)> buffer(
        gbm_bo_create_with_modifiers(gbm.get(), 1280, 720, GBM_FORMAT_ARGB8888, choices.data(),
                                     choices.size()),
        gbm_bo_destroy);
    auto bo = buffer.get();
    if (!bo)
        throw std::runtime_error("GBM could not allocate a compatible layout");
    auto modifier = gbm_bo_get_modifier(bo);
    int count = gbm_bo_get_plane_count(bo);
    if (count < 1 || count > 4)
        throw std::runtime_error("unexpected plane count");
    std::vector<VkSubresourceLayout> planes(count);
    for (int j = 0; j < count; j++) {
        if (gbm_bo_get_handle_for_plane(bo, j).u32 != gbm_bo_get_handle_for_plane(bo, 0).u32)
            throw std::runtime_error("multiple backing objects are unsupported");
        planes[j].rowPitch = gbm_bo_get_stride_for_plane(bo, j);
        planes[j].offset = gbm_bo_get_offset(bo, j);
    }
    probe::Fd dma(gbm_bo_get_fd_for_plane(bo, 0));
    probe::Image image(gpu.device);
    image.import_buffer(gpu, dma.value, 1280, 720, modifier, planes);
    printf("PASS %s 1280x720 BGRA import and bind, modifier 0x%016llx, planes %d\n", gpu.name.c_str(),
           static_cast<unsigned long long>(modifier), count);
    return 0;
} catch (const std::exception &e) {
    fprintf(stderr, "GBM import failed: %s\n", e.what());
    return 1;
}
