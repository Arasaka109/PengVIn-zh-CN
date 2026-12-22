#include "commands.hpp"
#include <cstddef>
#define __declspec(x)
#include "denoisers/include/ffx_denoiser.h"
#undef __declspec
#include "prepare.h"
#include "compose.h"
#include "rays.h"
#include "water.h"
#include "glass.h"
#include "reflection.h"
#include "mark.h"
#include "spread.h"
#include "diffuse.h"
#include "relight.h"
#include "shadow.h"
#include "visibility.h"

namespace rr {
struct Api {
    u32(WIN *create)(ffxContext *, ffxApiHeader *, void *);
    u32(WIN *destroy)(ffxContext *, void *);
    u32(WIN *dispatch)(ffxContext *, ffxApiHeader *);
    u32(WIN *configure)(ffxContext *, const ffxApiHeader *);
};
struct Backend {
    ffxApiHeader header;
    Device *device;
};
struct Frame {
    VkImageView inputs[8];
    VkImageView output;
    float view[16], projection[16], cameraDelta[3], jitter[2], previousX[4], previousY[4], previousZ[4];
    u32 reset, pattern;
    u64 exposure;
};
static_assert(sizeof(Api) == 32 && sizeof(Frame) == 288);
static_assert(offsetof(Frame, output) == 64);
static_assert(offsetof(Frame, view) == 72);
static_assert(offsetof(Frame, projection) == 136);
static_assert(offsetof(Frame, cameraDelta) == 200);
static_assert(offsetof(Frame, jitter) == 212);
static_assert(offsetof(Frame, previousX) == 220);
static_assert(offsetof(Frame, reset) == 268);
static_assert(offsetof(Frame, pattern) == 272);
static_assert(offsetof(Frame, exposure) == 280);

struct Geometry {
    float projection[4], previousX[4], previousY[4], previousZ[4], right[4], up[4], forward[4];
    u32 pattern, restarted;

    explicit Geometry(const Frame &frame) : pattern(frame.pattern), restarted(frame.reset) {
        const float scale[] = {1.0f / frame.projection[0], 1.0f / frame.projection[5]};
        projection[0] = scale[0];
        projection[1] = scale[1];
        projection[2] = frame.projection[10];
        projection[3] = frame.projection[14];
        std::copy_n(frame.previousX, 4, previousX);
        std::copy_n(frame.previousY, 4, previousY);
        std::copy_n(frame.previousZ, 4, previousZ);
        for (u32 axis = 0; axis < 3; ++axis) {
            right[axis] = frame.view[axis * 4] * scale[0];
            up[axis] = frame.view[axis * 4 + 1] * scale[1];
            forward[axis] = frame.view[axis * 4 + 2];
        }
        right[3] = up[3] = forward[3] = 0;
    }
};
static_assert(sizeof(Geometry) == 120);

enum class Signal : u32 { Reflections, Diffuse, Shadows, Rays, Water, Glass };

struct Context {
    Signal signal;
    Device device;
    Api api;
    ffxContext context{};
    FfxApiDimensions2D full, size;
    Pipeline prepare, compose, mark, spread;
    Resource *depths[2]{}, *depth{}, *motion{}, *normals{}, *albedo{}, *noisy{}, *filtered{};
    u32 index{}, stride, rows;

    Context(VkPhysicalDevice gpu, VkDevice vk, Api api, u32 width, u32 height, Signal signal, bool matrices, bool dots, const Context *sibling)
        : signal(signal),
          device(gpu, vk, matrices, dots, signal >= Signal::Rays,
                 sibling && signal >= Signal::Rays && sibling->signal >= Signal::Rays && sibling->device.matrices == matrices &&
                         sibling->device.dots == dots && sibling->size.width == width && sibling->size.height == height
                     ? sibling->device.pool
                     : std::make_shared<Pool>()),
          api(api), full{width * 2, height * 2}, size{width, height}, prepare(vk), compose(vk), mark(vk), spread(vk),
          stride((width + 511) / 512), rows((height + 7) / 8) {
        if (signal == Signal::Diffuse) size = {(width + 1) / 2, (height + 1) / 2};
    }
    ~Context() {
        if (context) api.destroy(&context, nullptr);
    }
    void init() {
        size_t shared = 0;
        auto image = [&](u32 format) {
            return device.share({3, 0, size.width, size.height, 1, 1, format, 1, 0, 0, 4}, shared++);
        };
        for (auto &history : depths)
            history = device.allocate({3, 0, size.width, size.height, 1, 1, 41, 1, 0, 0, 4});
        motion = image(10);
        normals = image(10);
        bool shadows = signal == Signal::Shadows;
        bool diffuse = signal == Signal::Diffuse;
        const bool sparse = device.sparse;
        albedo = shadows ? normals : image(10);
        noisy = image(shadows ? 54 : 10);
        filtered = image(shadows ? 54 : 10);
        for (u32 i = 0; i < 13; ++i)
            prepare.bindings.push_back({i < 7 || i == 12 ? VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE : VK_DESCRIPTOR_TYPE_STORAGE_IMAGE});
        compose.bindings.resize(diffuse ? 3 : shadows ? 4 : 5, {VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE});
        compose.bindings.push_back({VK_DESCRIPTOR_TYPE_STORAGE_IMAGE});
        if (sparse) {
            device.mask = device.allocate({1, 0, u64(maskWords(4)) * sizeof(u32), 1, 1, 1, 0, 1, 0, 0, 4});
            prepare.bindings.push_back({VK_DESCRIPTOR_TYPE_STORAGE_BUFFER});
            prepare.bindings.push_back({VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE});
            mark.bindings = {{VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE}, {VK_DESCRIPTOR_TYPE_STORAGE_BUFFER}};
            spread.bindings = {{VK_DESCRIPTOR_TYPE_STORAGE_BUFFER}};
            mark.init(mark_spv, sizeof(mark_spv), 0, 2 * sizeof(u32));
            spread.init(spread_spv, sizeof(spread_spv), 0, 2 * sizeof(u32));
        } else if (signal == Signal::Reflections) {
            prepare.bindings.push_back({VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE});
        }
        if (diffuse) {
            prepare.init(diffuse_spv, sizeof(diffuse_spv), 0, sizeof(Geometry));
            compose.init(relight_spv, sizeof(relight_spv), 0, sizeof(Geometry));
        } else if (shadows) {
            prepare.init(shadow_spv, sizeof(shadow_spv), 0, sizeof(Geometry));
            compose.init(visibility_spv, sizeof(visibility_spv), 0, sizeof(Geometry));
        } else if (sparse) {
            const auto build = [&](const auto &code) { prepare.init(code, sizeof(code), 0, sizeof(Geometry)); };
            if (signal == Signal::Water) build(water_spv);
            else if (signal == Signal::Glass) build(glass_spv);
            else build(rays_spv);
            compose.init(reflection_spv, sizeof(reflection_spv), 0, sizeof(Compose));
        } else {
            prepare.init(prepare_spv, sizeof(prepare_spv), 0, sizeof(Geometry));
            compose.init(compose_spv, sizeof(compose_spv), 0);
        }
        Backend backend{{2, nullptr}, &device};
        ffxCreateContextDescDenoiser desc{{FFX_API_CREATE_CONTEXT_DESC_TYPE_DENOISER, &backend.header},
                                          FFX_DENOISER_VERSION,
                                          size,
                                          shadows   ? FFX_DENOISER_SIGNAL_AMBIENT_OCCLUSION
                                          : diffuse ? FFX_DENOISER_SIGNAL_INDIRECT_DIFFUSE
                                                    : FFX_DENOISER_SIGNAL_INDIRECT_SPECULAR,
                                          0,
                                          0};
        u32 result = api.create(&context, &desc.header, nullptr);
        if (!device.error.empty()) throw std::runtime_error(device.error.text);
        if (result) throw std::runtime_error("ffxCreateContext: " + std::to_string(result));
        if (!context) throw std::runtime_error("Missing denoiser context");
        const auto tune = [&](FfxApiConfigureDenoiserKey key, float value) {
            const ffxConfigureDescDenoiserKeyValue desc{{FFX_API_CONFIGURE_DESC_TYPE_DENOISER_KEYVALUE, nullptr}, key, 1, &value};
            if (u32 status = api.configure(&context, &desc.header)) throw std::runtime_error("ffxConfigure: " + std::to_string(status));
        };
        if (sparse) tune(FFX_API_CONFIGURE_DENOISER_KEY_STABILITY_BIAS, 0.0f);
        if (diffuse) tune(FFX_API_CONFIGURE_DENOISER_KEY_DISOCCLUSION_THRESHOLD, 0.02f);
    }
    struct Compose {
        u64 exposure;
        u32 layered, unused;
    };
    u32 maskWords(u32 sections) const { return stride * (1 + rows * sections); }
    Cells cells(const Dispatch &job) const {
        const auto over = [](u32 value, u32 step) { return (value + step - 1) / step; };
        u32 width = 8, height = 8, x = job.x, y = job.y;
        if (job.layer && job.network) {
            const auto groups = job.network->groups(device.list.commands.uniforms->upload.data() + job.constants[0]);
            const u32 level = job.layer->level() + (job.layer->kind == Shrink);
            x = groups.x, y = groups.y;
            width = Network::columns << level;
            height = job.network->rows << level;
        } else if (job.layer) {
            width = (job.layer->kind == Shrink ? 32 : 16) << job.layer->level();
            height = job.layer->rows << job.layer->level();
        }
        const bool turned = job.layer && !job.network && job.layer->kind != Grow;
        if (turned) std::swap(x, y);
        if (width > 512 || x != over(size.width, width) || y != over(size.height, height))
            return {0, 0, 0, ~0u, 0, 0, 0};
        const u32 columns = std::max(width / 16, 1u);
        return {width, height, height - 1, columns == 32 ? ~0u : (1u << columns) - 1, turned, stride, stride};
    }
    FfxApiResource texture(Resource *r, bool write = false) const {
        FfxApiResource t{};
        t.resource = r;
        t.description.type = FFX_API_RESOURCE_TYPE_TEXTURE2D;
        t.description.format =
            r->desc.format == 41 ? FFX_API_SURFACE_FORMAT_R32_FLOAT
            : r->desc.format == 54 ? FFX_API_SURFACE_FORMAT_R16_FLOAT
                                   : FFX_API_SURFACE_FORMAT_R16G16B16A16_FLOAT;
        t.description.width = size.width;
        t.description.height = size.height;
        t.description.depth = t.description.mipCount = 1;
        t.description.usage = FFX_API_RESOURCE_USAGE_UAV;
        t.state = write ? FFX_API_RESOURCE_STATE_UNORDERED_ACCESS : FFX_API_RESOURCE_STATE_COMPUTE_READ;
        return t;
    }
    u32 plan(const Frame &frame) {
        auto &commands = device.list.commands;
        device.list.pass = nullptr;
        device.list.root = nullptr;
        commands.uniforms = nullptr;
        commands.copies.clear();
        commands.dispatches.clear();
        commands.begin = UINT64_MAX;
        commands.end = 0;
        depth = depths[index % 2];
        bool shadows = signal == Signal::Shadows;
        bool diffuse = signal == Signal::Diffuse;
        FfxApiDenoiserSignal images{texture(noisy), texture(filtered, true), 0};
        ffxDispatchDescDenoiserIndirectSpecular reflections{
            {FFX_API_DISPATCH_DESC_TYPE_DENOISER_INDIRECT_SPECULAR, nullptr}, images};
        ffxDispatchDescDenoiserIndirectDiffuse lighting{{FFX_API_DISPATCH_DESC_TYPE_DENOISER_INDIRECT_DIFFUSE, nullptr},
                                                        images};
        ffxDispatchDescDenoiserAmbientOcclusion visibility{
            {FFX_API_DISPATCH_DESC_TYPE_DENOISER_AMBIENT_OCCLUSION, nullptr}, images};
        ffxDispatchDescDenoiser desc{};
        desc.header = {FFX_API_DISPATCH_DESC_TYPE_DENOISER, shadows   ? &visibility.header
                                                            : diffuse ? &lighting.header
                                                                      : &reflections.header};
        desc.commandList = &device.list;
        desc.linearDepth = texture(depth);
        desc.motionVectors = texture(motion);
        desc.normals = texture(normals);
        if (diffuse)
            desc.diffuseAlbedo = texture(albedo);
        else if (!shadows)
            desc.specularAlbedo = texture(albedo);
        desc.motionVectorScale = {1, 1, 1};
        float scale = diffuse ? 0.5f : 1.0f;
        desc.jitterOffsets = {frame.jitter[0] * scale, frame.jitter[1] * scale};
        std::memcpy(&desc.cameraPositionDelta, frame.cameraDelta, sizeof(frame.cameraDelta));
        std::memcpy(&desc.view, frame.view, sizeof(frame.view));
        std::memcpy(&desc.projection, frame.projection, sizeof(frame.projection));
        desc.linearDepthBounds = {0.01f, 5000.0f};
        desc.renderSize = size;
        desc.frameIndex = index++;
        desc.flags = FFX_DENOISER_DISPATCH_NON_ENCODED_ALBEDO;
        if (frame.reset || !desc.frameIndex) desc.flags |= FFX_DENOISER_DISPATCH_RESET;
        u32 result = api.dispatch(&context, &desc.header);
        if (!device.error.empty()) throw std::runtime_error(device.error.text);
        if (result) throw std::runtime_error("ffxDispatch: " + std::to_string(result));
        if (commands.dispatches.empty()) throw std::runtime_error("Missing denoiser dispatches");
        if (!commands.uniforms || commands.end <= commands.begin)
            throw std::runtime_error("Missing denoiser constants");
        if (device.sparse)
            for (auto &job : commands.dispatches) job.cells = cells(job);
        device.planTransitions();
        return commands.dispatches.size();
    }
    void open(VkCommandBuffer cmd, const Frame &frame) noexcept {
        auto &pool = *device.pool;
        if (!pool.ready) {
            for (const auto &r : pool.resources)
                if (r.buffer) vkCmdFillBuffer(cmd, r.buffer, 0, VK_WHOLE_SIZE, 0);
            pool.ready = true;
        }
        const VkBuffer mask = device.mask->buffer;
        const u32 words = rows * stride, first = maskWords(1 + index % 3);
        if (frame.reset) {
            const VkClearColorValue nothing{};
            for (const auto &r : device.resources)
                if (r.image && !r.borrowed && !r.seeded)
                    vkCmdClearColorImage(cmd, r.image, VK_IMAGE_LAYOUT_GENERAL, &nothing, 1, &Resource::color);
            vkCmdFillBuffer(cmd, mask, 0, VK_WHOLE_SIZE, 0);
        } else {
            vkCmdFillBuffer(cmd, mask, 0, stride * sizeof(u32), 0);
            vkCmdFillBuffer(cmd, mask, first * sizeof(u32), words * sizeof(u32), 0);
        }
        barrier(cmd);
        Descriptors traced, all;
        traced.images[0] = {nullptr, frame.inputs[0], VK_IMAGE_LAYOUT_GENERAL};
        traced.buffers[1] = all.buffers[0] = {mask, 0, VK_WHOLE_SIZE};
        traced.bind(cmd, device.push, mark);
        const u32 place[] = {stride, first}, shape[] = {stride, rows};
        vkCmdPushConstants(cmd, mark.layout, VK_SHADER_STAGE_COMPUTE_BIT, 0, sizeof(place), place);
        vkCmdDispatch(cmd, (size.width + 7) / 8, rows, 1);
        passBarrier(cmd);
        all.bind(cmd, device.push, spread);
        vkCmdPushConstants(cmd, spread.layout, VK_SHADER_STAGE_COMPUTE_BIT, 0, sizeof(shape), shape);
        vkCmdDispatch(cmd, (words + 63) / 64, 1, 1);
        passBarrier(cmd);
    }
    void recordValidated(VkCommandBuffer cmd, const Frame &frame, const Commands &commands) noexcept {
        device.prepare(cmd);
        barrier(cmd);
        if (device.sparse) open(cmd, frame);
        Descriptors guides;
        for (u32 i = 0; i < 7; ++i)
            guides.images[i] = {nullptr, frame.inputs[i], VK_IMAGE_LAYOUT_GENERAL};
        u32 at = 7;
        for (auto *r : {depth, motion, normals, albedo, noisy})
            guides.images[at++] = {nullptr, r->view, VK_IMAGE_LAYOUT_GENERAL};
        guides.images[at++] = {nullptr, (depth == depths[0] ? depths[1] : depths[0])->view, VK_IMAGE_LAYOUT_GENERAL};
        if (device.sparse) guides.buffers[at++] = {device.mask->buffer, 0, VK_WHOLE_SIZE};
        guides.images[at] = {nullptr, frame.inputs[7], VK_IMAGE_LAYOUT_GENERAL};
        guides.bind(cmd, device.push, prepare);
        const Geometry geometry(frame);
        const bool reflections = signal == Signal::Reflections, diffuse = signal == Signal::Diffuse;
        vkCmdPushConstants(cmd, prepare.layout, VK_SHADER_STAGE_COMPUTE_BIT, 0, sizeof(geometry), &geometry);
        vkCmdDispatch(cmd, (size.width + 7) / 8, (size.height + 7) / 8, 1);
        commands.record(cmd, device.push, device.sampler);
        Descriptors result;
        at = 0;
        auto show = [&](VkImageView view) { result.images[at++] = {nullptr, view, VK_IMAGE_LAYOUT_GENERAL}; };
        show(filtered->view);
        if (diffuse) {
            show(frame.inputs[2]);
            show(frame.inputs[4]);
        } else if (device.sparse) {
            show(normals->view);
            show(depth->view);
            show(frame.inputs[0]);
            show(frame.inputs[signal == Signal::Rays ? 6 : 4]);
        } else {
            show(noisy->view);
            show(normals->view);
            if (reflections) show(frame.inputs[6]);
            show(depth->view);
        }
        show(frame.output);
        result.bind(cmd, device.push, compose);
        if (device.sparse) {
            const Compose constants{frame.exposure, signal != Signal::Rays, 0};
            vkCmdPushConstants(cmd, compose.layout, VK_SHADER_STAGE_COMPUTE_BIT, 0, sizeof(constants), &constants);
        } else if (!reflections)
            vkCmdPushConstants(cmd, compose.layout, VK_SHADER_STAGE_COMPUTE_BIT, 0, sizeof(geometry), &geometry);
        const u32 width = diffuse ? full.width : size.width;
        const u32 height = diffuse ? full.height >> frame.pattern : size.height;
        vkCmdDispatch(cmd, (width + 7) / 8, (height + 7) / 8, 1);
        barrier(cmd);
    }
};

template <class F> const char *run(F body) noexcept {
    try {
        body();
        return nullptr;
    } catch (const std::exception &e) {
        thread_local char message[256];
        std::snprintf(message, sizeof(message), "%s", e.what());
        return message;
    } catch (...) {
        return "Denoiser operation failed";
    }
}

extern "C" const char *rr_create(VkPhysicalDevice gpu, VkDevice vk, const Api *api, u32 width, u32 height,
                                 Signal signal, u32 network, const Context *sibling, Context **out) {
    if (out) *out = nullptr;
    if (!gpu || !vk || !api || !api->create || !api->destroy || !api->dispatch || !api->configure || !width || !height || !out ||
        signal > Signal::Glass)
        return "Invalid denoiser context parameters";
    return run([&] {
        auto ctx = std::make_unique<Context>(gpu, vk, *api, width, height, signal, network & 1, network & 2, sibling);
        ctx->init();
        *out = ctx.release();
    });
}
extern "C" const char *rr_plan(Context *ctx, const Frame *frame, u32 *count) {
    if (count) *count = 0;
    if (!ctx || !frame || !frame->output || frame->pattern > 1 || !count ||
        (ctx->device.sparse && !frame->exposure))
        return "Missing denoiser frame";
    for (auto view : frame->inputs)
        if (!view) return "Missing denoiser input";
    return run([&] { *count = ctx->plan(*frame); });
}
extern "C" void rr_record(Context *ctx, VkCommandBuffer cmd, const Frame *frame) {
    ctx->recordValidated(cmd, *frame, ctx->device.list.commands);
}
extern "C" void rr_destroy(Context *ctx) {
    delete ctx;
}
extern "C" Method rr_import(u32 index) {
    const Method functions[] = {reinterpret_cast<Method>(factory), reinterpret_cast<Method>(amdInterface),
                                reinterpret_cast<Method>(serialize)};
    return index < std::size(functions) ? functions[index] : nullptr;
}
}
