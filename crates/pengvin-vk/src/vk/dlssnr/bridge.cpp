// Build-time adapter for the pinned DLSSNR-AMD Vulkan runtime.
#include "nr_runtime.hpp"

#include <cstdio>
#include <exception>

namespace {
void report(char* error, size_t capacity, const std::exception& cause) {
    std::snprintf(error, capacity, "%s", cause.what());
}
}

extern "C" __attribute__((visibility("default"))) nr::Runtime* pengvin_dlssnr_create_v1(
    VkInstance instance, VkPhysicalDevice physical, VkDevice device, VkQueue queue,
    uint32_t family, const void* queue_context, void* (*lock_queue)(const void*), void (*unlock_queue)(void*),
    const char* root, uint32_t width, uint32_t height, VkFormat format,
    int network, char* error, size_t capacity) noexcept {
    try {
        nr::HostDevice host{};
        host.instance = instance;
        host.physical = physical;
        host.device = device;
        host.queue = queue;
        host.queue_family = family;
        // At 94190508, linux/src/core/nr_runtime.cpp:2174 clears both callbacks
        // before the constructor returns and this stack guard goes out of scope.
        void* guard = nullptr;
        host.queue_lock = [&] { guard = lock_queue(queue_context); };
        host.queue_unlock = [&] { unlock_queue(guard); };
        nr::RuntimeConfig config{};
        config.root = root;
        config.width = width;
        config.height = height;
        config.colour_format = format;
        config.network = network;
        nr::TemporalConfig temporal{};
        temporal.enable = true;
        return new nr::Runtime(host, config, {}, temporal);
    } catch (const std::exception& cause) {
        report(error, capacity, cause);
        return nullptr;
    }
}

extern "C" __attribute__((visibility("default"))) int pengvin_dlssnr_record_v1(
    nr::Runtime* runtime, VkCommandBuffer cmd, VkImage image, VkFormat format,
    uint32_t width, uint32_t height, bool reset, char* error, size_t capacity) noexcept {
    try {
        nr::ColourFrame frame{};
        frame.image = image;
        frame.format = format;
        frame.width = width;
        frame.height = height;
        frame.before = frame.after = VK_IMAGE_LAYOUT_PRESENT_SRC_KHR;
        frame.usage = VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT;
        return runtime->record_temporal(cmd, frame, {}, {reset, 0}).frame.applied;
    } catch (const std::exception& cause) {
        report(error, capacity, cause);
        return -1;
    }
}

extern "C" __attribute__((visibility("default"))) void pengvin_dlssnr_destroy_v1(nr::Runtime* runtime) noexcept {
    delete runtime;
}
