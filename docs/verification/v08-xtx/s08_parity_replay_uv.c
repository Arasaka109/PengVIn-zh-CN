// S08 RX 6750 XT GPU Parity + Paired ABBA/BAAB Timing Harness
// Compares production translated SPIR-V (c2082_rdna2_structures.spv) vs
// production native SPIR-V (ray_binning_native_ftz.spv) on real RDNA2 HW
// with VK_KHR_acceleration_structure + VK_EXT_descriptor_buffer + RADV.raw_desc.
//
// Build: gcc -O2 -Wall -Wextra s08_parity.c -o s08_parity -lvulkan -lm
// Run inside gamescope --backend headless:
//   ./s08_parity <translated.spv> <native.spv> [--parity] [--bench]

#define _GNU_SOURCE
#include <math.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <vulkan/vulkan.h>

#define CHECK_VK(expr) do { \
    VkResult _r = (expr); \
    if (_r != VK_SUCCESS) { \
        fprintf(stderr, "VK ERROR %d at %s:%d: %s\n", _r, __FILE__, __LINE__, #expr); \
        exit(1); \
    } \
} while (0)

#define ARENA_VA   0x40000000ULL
#define ARENA_SIZE (16ULL * 1024 * 1024)
#define AS_VA      0x50000000ULL
#define AS_SIZE    (16ULL * 1024 * 1024)
#define RQ_PAGE_VA 0x1ffec00000ULL
#define RQ_PAGE_SZ 65536ULL

#define VK_UM_TAG_RADV 0x72616476756d0001ULL
#define VK_MEMORY_ALIAS_SPACE_BIT_RADV    0x80000000u
#define VK_MEMORY_ALIAS_IDENTITY_BIT_RADV 0x04000000u

typedef struct {
    uint64_t address;
    uint64_t size;
    uint64_t pool;
    uint64_t offset;
    uint32_t flags;
    uint32_t _pad;
} VkUnifiedMemoryBindPENGVIN;

#define VK_UNIFIED_MEMORY_BIND_DEVICE_MEMORY_BIT_PENGVIN 0x2u
#define VK_UNIFIED_MEMORY_EFFECT_NOW_PENGVIN 0u

typedef VkResult (VKAPI_PTR *PFN_vkBindUnifiedMemoryPENGVIN)(
    VkDevice device, uint32_t bindCount, const VkUnifiedMemoryBindPENGVIN *pBinds,
    uint32_t effect, uint32_t *pFailedBind);

typedef struct {
    uint64_t offset;
    uint64_t size;
    void *pAddress;
    VkDeviceSize aliasSize;
    uint32_t protection;
    uint32_t unmap;
    void **ppData;
} VkUmTagRADV;

// Arena layout (all offsets 256-byte aligned, within 64 MiB):
#define OFF_GLOBAL_DESC  0x00000000u  // 8 KiB
#define OFF_PASS_DESC    0x00002000u  // 4 KiB
#define OFF_BINDLESS     0x00004000u  // 16 KiB (512 entries * 32 B)
#define OFF_CB1020       0x00008000u  // 4 KiB
#define OFF_CB1080       0x00009000u  // 4 KiB
#define OFF_CB320        0x0000a000u  // 4 KiB
#define OFF_CB380        0x0000b000u  // 4 KiB
#define OFF_CBCAM        0x0000c000u  // 4 KiB
#define OFF_CB2A0        0x0000d000u  // 4 KiB
#define OFF_MATERIALS    0x00010000u  // 256 KiB (up to 2048 * 0x74)
#define OFF_PLANES       0x00050000u  // 4 KiB
#define OFF_OBJ_BUF      0x00052000u  // 64 KiB
#define OFF_INST_NEAR    0x00062000u  // 64 KiB
#define OFF_INST_FAR     0x00072000u  // 64 KiB
#define OFF_IDX_COMP_0   0x00082000u  // 16 KiB
#define OFF_IDX_COMP_1   0x00086000u  // 16 KiB
#define OFF_IDX_DIRECT   0x0008a000u  // 16 KiB
#define OFF_UV_FLOAT     0x00090000u  // 16 KiB
#define OFF_UV_SNORM     0x00094000u  // 16 KiB
#define OFF_VC_BUF       0x00098000u  // 16 KiB
#define OFF_CHUNKS       0x000a0000u  // 64 KiB (up to 16384 chunks)
#define OFF_RAYS         0x000b0000u  // 512 KiB (up to 131072 rays)

// Writable output buffers inside arena (zeroed/seeded before each run):
#define OFF_OUT_START    0x00200000u
#define OFF_OUT_200      0x00200000u  // main_words (2 MiB)
#define OFF_OUT_1C0      0x00400000u  // packed_hit (512 KiB)
#define OFF_OUT_180      0x00480000u  // irradiance probes D16x4 (512 KiB)
#define OFF_OUT_1A0      0x00500000u  // feedback store (64 KiB)
#define OFF_OUT_160      0x00510000u  // histogram bin_a (64 KiB)
#define OFF_OUT_1E0      0x00520000u  // histogram bin_b (64 KiB)
#define OFF_OUT_END      0x00530000u

// Geometry + AS staging live in separate as_buf:
#define OFF_AS_START     0x00000000u

// Image dimensions for parity & bench
#define IMG_W 256u
#define IMG_H 256u
#define ALPHA_TEX_W 16u
#define ALPHA_TEX_H 16u

static uint32_t f2u(float f) { uint32_t u; memcpy(&u, &f, 4); return u; }
static float u2f(uint32_t u) { float f; memcpy(&f, &u, 4); return f; }

static uint16_t f32_to_f16(float f) {
    uint32_t x = f2u(f);
    uint32_t sign = (x >> 16) & 0x8000u;
    int32_t exp = (int32_t)((x >> 23) & 0xffu) - 127 + 15;
    uint32_t mant = x & 0x7fffffu;
    if (exp <= 0) return (uint16_t)sign;
    if (exp >= 31) return (uint16_t)(sign | 0x7c00u);
    return (uint16_t)(sign | ((uint32_t)exp << 10) | (mant >> 13));
}

// GFX10 V# encoders matching crates/pengvin-gpu/src/d3d12x/descriptors/native.rs
static void encode_cbv_vsharp(uint32_t out[4], uint64_t va, uint32_t bytes) {
    uint64_t q0 = va + 0x0010000000000000ULL;
    uint64_t q1 = (uint64_t)((bytes + 15u) / 16u) + 0x0002403C00000000ULL;
    out[0] = (uint32_t)q0;
    out[1] = (uint32_t)(q0 >> 32);
    out[2] = (uint32_t)q1;
    out[3] = (uint32_t)(q1 >> 32);
}

static void encode_raw_vsharp(uint32_t out[4], uint64_t va, uint32_t bytes) {
    out[0] = (uint32_t)va;
    out[1] = (uint32_t)((va >> 32) & 0xffffu);
    out[2] = bytes;
    out[3] = 0xFACu | (20u << 12) | (1u << 24) | (3u << 28);
}

static void encode_structured_vsharp(uint32_t out[4], uint64_t va, uint32_t num_records, uint32_t stride) {
    out[0] = (uint32_t)va;
    out[1] = (uint32_t)((va >> 32) & 0xffffu) | ((stride & 0x3fffu) << 16);
    out[2] = num_records;
    out[3] = 0xFACu | (20u << 12) | (1u << 24) | (1u << 28);
}

// gfx_fmt: 20=R32_UINT, 22=R32_FLOAT, 71=R16G16B16A16_FLOAT
static void encode_typed_vsharp(uint32_t out[4], uint64_t va, uint32_t num_records, uint32_t stride, uint32_t gfx_fmt, uint32_t dst_sel) {
    out[0] = (uint32_t)va;
    out[1] = (uint32_t)((va >> 32) & 0xffffu) | ((stride & 0x3fffu) << 16);
    out[2] = num_records;
    out[3] = dst_sel | (gfx_fmt << 12) | (1u << 24) | (1u << 28);
}

static uint32_t dst_sel_x001(void) { return 4u | (0u << 3) | (0u << 6) | (1u << 9); }
static uint32_t dst_sel_xyzw(void) { return 4u | (5u << 3) | (6u << 6) | (7u << 9); }

typedef struct {
    VkImage image;
    VkDeviceMemory mem;
    VkImageView view;
    void *mapped;
    VkDeviceSize size;
    VkDeviceSize row_pitch;
    uint32_t width, height, bpp;
    uint32_t tsharp_srv[8];
    uint32_t tsharp_uav[8];
} HostImage;

typedef struct {
    VkInstance inst;
    VkPhysicalDevice pd;
    VkDevice dev;
    VkQueue queue;
    uint32_t qfam;
    VkCommandPool pool;
    VkCommandBuffer cmd;
    VkFence fence;
    VkQueryPool qpool;
    float timestamp_period;
    VkPhysicalDeviceMemoryProperties mem_props;
    VkPhysicalDeviceDescriptorBufferPropertiesEXT db_props;

    PFN_vkGetDescriptorEXT pfnGetDescriptorEXT;
    PFN_vkSetDebugUtilsObjectTagEXT pfnSetDebugTag;
    PFN_vkBindUnifiedMemoryPENGVIN pfnBindUM;
    PFN_vkCreateAccelerationStructureKHR pfnCreateAS;
    PFN_vkDestroyAccelerationStructureKHR pfnDestroyAS;
    PFN_vkGetAccelerationStructureBuildSizesKHR pfnGetASBuildSizes;
    PFN_vkCmdBuildAccelerationStructuresKHR pfnCmdBuildAS;
    PFN_vkGetAccelerationStructureDeviceAddressKHR pfnGetASAddr;

    VkDeviceMemory anchor_mem;
    uint32_t identity_type;

    VkDeviceMemory arena_mem;
    uint8_t *arena;
    uint64_t arena_va;

    VkBuffer as_buf;
    VkDeviceMemory as_backing_mem;
    VkDeviceMemory as_id_mem;
    uint8_t *as_mem_ptr;
    uint64_t as_va;

    VkDeviceMemory rq_mem;
    uint32_t *rq_page;
    uint64_t rq_va;

    VkPipelineLayout pl;
    VkPipeline pipe_base;
    VkPipeline pipe_cand;

    // Images
    HostImage img_280;  // pass[0x280] R32_UINT (packed GBuffer header v0)
    HostImage img_140;  // pass[0x140] R32_SFLOAT (depth)
    HostImage img_220;  // pass[0x220] R32_UINT (OUT: vertex color signed RGB9E5)
    HostImage img_240;  // pass[0x240] R32G32B32A32_UINT (RMW OUT: .x = out_dist)
    HostImage img_260;  // pass[0x260] R32_UINT (OUT: bin ID)
    HostImage img_120;  // pass[0x120] R8G8B8A8_UNORM (gbuf normal)
    HostImage img_100;  // pass[0x100] R32_SFLOAT (prev depth for disocclusion)
    HostImage img_bc0;  // global[0xbc0] R32_SFLOAT (screen-space depth)
    HostImage img_840;  // global[0x840] R32G32_SFLOAT (motion vectors)
    HostImage img_fa0;  // global[0xfa0] R32_SFLOAT (alt depth A)
    HostImage img_980;  // global[0x980] R32_SFLOAT (alt depth B)
    HostImage img_alpha0; // bindless[10] R8G8B8A8_UNORM (alpha texture 0: high alpha)
    HostImage img_alpha1; // bindless[11] R8G8B8A8_UNORM (alpha texture 1: checkerboard alpha)

    // Acceleration structures
    VkAccelerationStructureKHR blas_list[4];
    uint64_t blas_va[4];
    VkAccelerationStructureKHR tlas_near, tlas_far, tlas_vis;
    uint64_t tlas_near_va, tlas_far_va, tlas_vis_va;
    uint32_t as_cursor;
} Ctx;

static uint32_t find_mem_type(Ctx *c, uint32_t bits, VkMemoryPropertyFlags req) {
    for (uint32_t i = 0; i < c->mem_props.memoryTypeCount; i++) {
        if ((bits & (1u << i)) && (c->mem_props.memoryTypes[i].propertyFlags & req) == req)
            return i;
    }
    fprintf(stderr, "no matching memory type for bits=0x%x req=0x%x\n", bits, req);
    exit(1);
}

static void um_request(Ctx *c, VkDeviceMemory mem, uint64_t offset, uint64_t size,
                       uint64_t va, uint32_t prot) {
    void *out = NULL;
    VkUmTagRADV tag = {
        .offset = offset,
        .size = size,
        .pAddress = (void *)(uintptr_t)va,
        .aliasSize = 0,
        .protection = prot,
        .unmap = 0,
        .ppData = &out,
    };
    VkDebugUtilsObjectTagInfoEXT info = {
        .sType = VK_STRUCTURE_TYPE_DEBUG_UTILS_OBJECT_TAG_INFO_EXT,
        .objectType = VK_OBJECT_TYPE_DEVICE_MEMORY,
        .objectHandle = (uint64_t)(uintptr_t)mem,
        .tagName = VK_UM_TAG_RADV,
        .tagSize = sizeof(tag),
        .pTag = &tag,
    };
    CHECK_VK(c->pfnSetDebugTag(c->dev, &info));
}

static void init_identity_space(Ctx *c) {
    // Find identity memory type (flags==0, heap size == 1<<47)
    c->identity_type = UINT32_MAX;
    for (uint32_t i = 0; i < c->mem_props.memoryTypeCount; i++) {
        uint32_t hi = c->mem_props.memoryTypes[i].heapIndex;
        if (c->mem_props.memoryTypes[i].propertyFlags == 0 &&
            c->mem_props.memoryHeaps[hi].size == (1ULL << 47)) {
            c->identity_type = i;
            break;
        }
    }
    if (c->identity_type == UINT32_MAX) {
        fprintf(stderr, "ERROR: patched RADV identity memory type not found\n");
        exit(1);
    }
    uint32_t hv = find_mem_type(c, ~0u,
        VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    VkMemoryAllocateInfo mai = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .allocationSize = 65536,
        .memoryTypeIndex = hv,
    };
    CHECK_VK(vkAllocateMemory(c->dev, &mai, NULL, &c->anchor_mem));
    // Declare identity VA space: [4 MiB .. 128 GiB)
    um_request(c, c->anchor_mem, 0, (1ULL << 37) - (4ULL << 20), 4ULL << 20,
               VK_MEMORY_ALIAS_SPACE_BIT_RADV | VK_MEMORY_ALIAS_IDENTITY_BIT_RADV);
}

static void alloc_identity_region(Ctx *c, uint64_t va, VkDeviceSize size,
                                  VkDeviceMemory *mem, void **mapped, uint64_t *out_va) {
    uint32_t hv = find_mem_type(c, ~0u,
        VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    VkMemoryAllocateInfo mai = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .allocationSize = size,
        .memoryTypeIndex = hv,
    };
    CHECK_VK(vkAllocateMemory(c->dev, &mai, NULL, mem));
    CHECK_VK(vkMapMemory(c->dev, *mem, 0, size, 0, mapped));
    VkUnifiedMemoryBindPENGVIN bind = {
        .address = va,
        .size = size,
        .pool = (uint64_t)(uintptr_t)*mem,
        .offset = 0,
        .flags = VK_UNIFIED_MEMORY_BIND_DEVICE_MEMORY_BIT_PENGVIN,
        ._pad = 0,
    };
    uint32_t failed = 0;
    CHECK_VK(c->pfnBindUM(c->dev, 1, &bind, VK_UNIFIED_MEMORY_EFFECT_NOW_PENGVIN, &failed));
    *out_va = va;
    fprintf(stderr, "bound identity region VA=0x%llx size=%llu B\n",
            (unsigned long long)va, (unsigned long long)size);
}

static void alloc_identity_as_buffer(Ctx *c, uint64_t va, VkDeviceSize size) {
    alloc_identity_region(c, va, size, &c->as_backing_mem, (void **)&c->as_mem_ptr, &c->as_va);
    VkBufferCreateInfo bci = {
        .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
        .size = size,
        .usage = VK_BUFFER_USAGE_STORAGE_BUFFER_BIT
               | VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT
               | VK_BUFFER_USAGE_ACCELERATION_STRUCTURE_STORAGE_BIT_KHR
               | VK_BUFFER_USAGE_ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_BIT_KHR,
        .sharingMode = VK_SHARING_MODE_EXCLUSIVE,
    };
    CHECK_VK(vkCreateBuffer(c->dev, &bci, NULL, &c->as_buf));
    VkMemoryOpaqueCaptureAddressAllocateInfo moca = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_OPAQUE_CAPTURE_ADDRESS_ALLOCATE_INFO,
        .opaqueCaptureAddress = va,
    };
    VkMemoryAllocateFlagsInfo afi = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_FLAGS_INFO,
        .pNext = &moca,
        .flags = VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_BIT | VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_CAPTURE_REPLAY_BIT,
    };
    VkMemoryAllocateInfo mai = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .pNext = &afi,
        .allocationSize = size,
        .memoryTypeIndex = c->identity_type,
    };
    CHECK_VK(vkAllocateMemory(c->dev, &mai, NULL, &c->as_id_mem));
    CHECK_VK(vkBindBufferMemory(c->dev, c->as_buf, c->as_id_mem, 0));
    VkBufferDeviceAddressInfo bdai = { .sType = VK_STRUCTURE_TYPE_BUFFER_DEVICE_ADDRESS_INFO, .buffer = c->as_buf };
    uint64_t got = vkGetBufferDeviceAddress(c->dev, &bdai);
    if (got != va) {
        fprintf(stderr, "ERROR: identity AS buffer wanted 0x%llx got 0x%llx\n",
                (unsigned long long)va, (unsigned long long)got);
        exit(1);
    }
}

static void create_host_image(Ctx *c, HostImage *hi, uint32_t w, uint32_t h,
                              VkFormat fmt, uint32_t bpp, bool storage) {
    memset(hi, 0, sizeof(*hi));
    hi->width = w; hi->height = h; hi->bpp = bpp;
    VkImageCreateInfo ici = {
        .sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
        .imageType = VK_IMAGE_TYPE_2D,
        .format = fmt,
        .extent = { w, h, 1 },
        .mipLevels = 1,
        .arrayLayers = 1,
        .samples = VK_SAMPLE_COUNT_1_BIT,
        .tiling = VK_IMAGE_TILING_LINEAR,
        .usage = VK_IMAGE_USAGE_SAMPLED_BIT | (storage ? VK_IMAGE_USAGE_STORAGE_BIT : 0u),
        .sharingMode = VK_SHARING_MODE_EXCLUSIVE,
        .initialLayout = VK_IMAGE_LAYOUT_PREINITIALIZED,
    };
    CHECK_VK(vkCreateImage(c->dev, &ici, NULL, &hi->image));
    VkMemoryRequirements mr;
    vkGetImageMemoryRequirements(c->dev, hi->image, &mr);
    VkMemoryAllocateInfo mai = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .allocationSize = mr.size,
        .memoryTypeIndex = find_mem_type(c, mr.memoryTypeBits,
            VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT),
    };
    CHECK_VK(vkAllocateMemory(c->dev, &mai, NULL, &hi->mem));
    CHECK_VK(vkBindImageMemory(c->dev, hi->image, hi->mem, 0));
    CHECK_VK(vkMapMemory(c->dev, hi->mem, 0, mr.size, 0, &hi->mapped));
    hi->size = mr.size;
    memset(hi->mapped, 0, hi->size);

    VkImageSubresource sub = { .aspectMask = VK_IMAGE_ASPECT_COLOR_BIT, .mipLevel = 0, .arrayLayer = 0 };
    VkSubresourceLayout lay;
    vkGetImageSubresourceLayout(c->dev, hi->image, &sub, &lay);
    hi->row_pitch = lay.rowPitch;

    VkImageViewCreateInfo ivci = {
        .sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
        .image = hi->image,
        .viewType = VK_IMAGE_VIEW_TYPE_2D,
        .format = fmt,
        .subresourceRange = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1 },
    };
    CHECK_VK(vkCreateImageView(c->dev, &ivci, NULL, &hi->view));

    VkDescriptorImageInfo dii = { .imageView = hi->view, .imageLayout = VK_IMAGE_LAYOUT_GENERAL };
    VkDescriptorGetInfoEXT dgi = {
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_GET_INFO_EXT,
        .type = VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE,
        .data.pSampledImage = &dii,
    };
    c->pfnGetDescriptorEXT(c->dev, &dgi, 32, hi->tsharp_srv);
    if (storage) {
        dgi.type = VK_DESCRIPTOR_TYPE_STORAGE_IMAGE;
        dgi.data.pStorageImage = &dii;
        c->pfnGetDescriptorEXT(c->dev, &dgi, 32, hi->tsharp_uav);
    } else {
        memcpy(hi->tsharp_uav, hi->tsharp_srv, 32);
    }
}

static void transition_image_general(Ctx *c, HostImage *hi) {
    VkImageMemoryBarrier b = {
        .sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
        .srcAccessMask = VK_ACCESS_HOST_WRITE_BIT,
        .dstAccessMask = VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT,
        .oldLayout = VK_IMAGE_LAYOUT_PREINITIALIZED,
        .newLayout = VK_IMAGE_LAYOUT_GENERAL,
        .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
        .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
        .image = hi->image,
        .subresourceRange = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1 },
    };
    vkCmdPipelineBarrier(c->cmd, VK_PIPELINE_STAGE_HOST_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
                         0, 0, NULL, 0, NULL, 1, &b);
}

static uint32_t as_alloc(Ctx *c, uint32_t bytes, uint32_t align) {
    uint32_t off = (c->as_cursor + align - 1u) & ~(align - 1u);
    if (off + bytes > AS_SIZE) { fprintf(stderr, "AS buffer OOM\n"); exit(1); }
    c->as_cursor = off + bytes;
    memset(c->as_mem_ptr + off, 0, bytes);
    return off;
}

typedef struct {
    float v[3][3];
} Tri;

static void build_blas(Ctx *c, int slot, const Tri *tris, uint32_t num_geoms,
                       const uint32_t *tris_per_geom, const bool *opaque_per_geom) {
    VkAccelerationStructureGeometryKHR geoms[8];
    VkAccelerationStructureBuildRangeInfoKHR ranges[8];
    uint32_t max_prims[8];
    uint32_t total_tris = 0;
    for (uint32_t g = 0; g < num_geoms; g++) total_tris += tris_per_geom[g];

    uint32_t vb_off = as_alloc(c, total_tris * 3 * 12, 256);
    memcpy(c->as_mem_ptr + vb_off, tris, total_tris * sizeof(Tri));

    uint32_t cur_tri = 0;
    for (uint32_t g = 0; g < num_geoms; g++) {
        memset(&geoms[g], 0, sizeof(geoms[g]));
        geoms[g].sType = VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_KHR;
        geoms[g].geometryType = VK_GEOMETRY_TYPE_TRIANGLES_KHR;
        geoms[g].flags = opaque_per_geom[g] ? VK_GEOMETRY_OPAQUE_BIT_KHR : 0u;
        geoms[g].geometry.triangles.sType = VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_TRIANGLES_DATA_KHR;
        geoms[g].geometry.triangles.vertexFormat = VK_FORMAT_R32G32B32_SFLOAT;
        geoms[g].geometry.triangles.vertexData.deviceAddress = c->as_va + vb_off + cur_tri * sizeof(Tri);
        geoms[g].geometry.triangles.vertexStride = 12;
        geoms[g].geometry.triangles.maxVertex = tris_per_geom[g] * 3 - 1;
        geoms[g].geometry.triangles.indexType = VK_INDEX_TYPE_NONE_KHR;
        max_prims[g] = tris_per_geom[g];
        ranges[g] = (VkAccelerationStructureBuildRangeInfoKHR){ .primitiveCount = tris_per_geom[g] };
        cur_tri += tris_per_geom[g];
    }

    VkAccelerationStructureBuildGeometryInfoKHR bgi = {
        .sType = VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_BUILD_GEOMETRY_INFO_KHR,
        .type = VK_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL_KHR,
        .flags = VK_BUILD_ACCELERATION_STRUCTURE_PREFER_FAST_TRACE_BIT_KHR
               | VK_BUILD_ACCELERATION_STRUCTURE_ALLOW_DATA_ACCESS_KHR,
        .mode = VK_BUILD_ACCELERATION_STRUCTURE_MODE_BUILD_KHR,
        .geometryCount = num_geoms,
        .pGeometries = geoms,
    };
    VkAccelerationStructureBuildSizesInfoKHR sizes = {
        .sType = VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_BUILD_SIZES_INFO_KHR,
    };
    c->pfnGetASBuildSizes(c->dev, VK_ACCELERATION_STRUCTURE_BUILD_TYPE_DEVICE_KHR, &bgi, max_prims, &sizes);

    uint32_t as_off = as_alloc(c, (uint32_t)sizes.accelerationStructureSize, 256);
    uint32_t sc_off = as_alloc(c, (uint32_t)sizes.buildScratchSize, 256);

    VkAccelerationStructureCreateInfoKHR asci = {
        .sType = VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_CREATE_INFO_KHR,
        .buffer = c->as_buf,
        .offset = as_off,
        .size = sizes.accelerationStructureSize,
        .type = VK_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL_KHR,
    };
    CHECK_VK(c->pfnCreateAS(c->dev, &asci, NULL, &c->blas_list[slot]));
    bgi.dstAccelerationStructure = c->blas_list[slot];
    bgi.scratchData.deviceAddress = c->as_va + sc_off;

    const VkAccelerationStructureBuildRangeInfoKHR *pRange = ranges;
    c->pfnCmdBuildAS(c->cmd, 1, &bgi, &pRange);

    VkAccelerationStructureDeviceAddressInfoKHR dai = {
        .sType = VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_DEVICE_ADDRESS_INFO_KHR,
        .accelerationStructure = c->blas_list[slot],
    };
    c->blas_va[slot] = c->pfnGetASAddr(c->dev, &dai);
}

static void build_tlas(Ctx *c, const VkAccelerationStructureInstanceKHR *insts, uint32_t count,
                       VkAccelerationStructureKHR *out_as, uint64_t *out_va) {
    uint32_t ib_off = as_alloc(c, count * sizeof(*insts), 256);
    memcpy(c->as_mem_ptr + ib_off, insts, count * sizeof(*insts));

    VkAccelerationStructureGeometryKHR geom = {
        .sType = VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_KHR,
        .geometryType = VK_GEOMETRY_TYPE_INSTANCES_KHR,
        .geometry.instances = {
            .sType = VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_INSTANCES_DATA_KHR,
            .data.deviceAddress = c->as_va + ib_off,
        },
    };
    VkAccelerationStructureBuildGeometryInfoKHR bgi = {
        .sType = VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_BUILD_GEOMETRY_INFO_KHR,
        .type = VK_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL_KHR,
        .flags = VK_BUILD_ACCELERATION_STRUCTURE_PREFER_FAST_TRACE_BIT_KHR,
        .mode = VK_BUILD_ACCELERATION_STRUCTURE_MODE_BUILD_KHR,
        .geometryCount = 1,
        .pGeometries = &geom,
    };
    VkAccelerationStructureBuildSizesInfoKHR sizes = {
        .sType = VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_BUILD_SIZES_INFO_KHR,
    };
    c->pfnGetASBuildSizes(c->dev, VK_ACCELERATION_STRUCTURE_BUILD_TYPE_DEVICE_KHR, &bgi, &count, &sizes);

    uint32_t as_off = as_alloc(c, (uint32_t)sizes.accelerationStructureSize, 256);
    uint32_t sc_off = as_alloc(c, (uint32_t)sizes.buildScratchSize, 256);

    VkAccelerationStructureCreateInfoKHR asci = {
        .sType = VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_CREATE_INFO_KHR,
        .buffer = c->as_buf,
        .offset = as_off,
        .size = sizes.accelerationStructureSize,
        .type = VK_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL_KHR,
    };
    CHECK_VK(c->pfnCreateAS(c->dev, &asci, NULL, out_as));
    bgi.dstAccelerationStructure = *out_as;
    bgi.scratchData.deviceAddress = c->as_va + sc_off;

    VkAccelerationStructureBuildRangeInfoKHR range = { .primitiveCount = count };
    const VkAccelerationStructureBuildRangeInfoKHR *pRange = &range;
    c->pfnCmdBuildAS(c->cmd, 1, &bgi, &pRange);

    VkAccelerationStructureDeviceAddressInfoKHR dai = {
        .sType = VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_DEVICE_ADDRESS_INFO_KHR,
        .accelerationStructure = *out_as,
    };
    *out_va = c->pfnGetASAddr(c->dev, &dai);
}

static VkPipeline load_pipeline(Ctx *c, const char *path) {
    FILE *f = fopen(path, "rb");
    if (!f) { perror(path); exit(1); }
    fseek(f, 0, SEEK_END);
    size_t sz = (size_t)ftell(f);
    fseek(f, 0, SEEK_SET);
    uint32_t *code = malloc(sz);
    if (fread(code, 1, sz, f) != sz) { perror("fread"); exit(1); }
    fclose(f);

    VkShaderModuleCreateInfo smci = {
        .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
        .codeSize = sz,
        .pCode = code,
    };
    VkShaderModule mod;
    CHECK_VK(vkCreateShaderModule(c->dev, &smci, NULL, &mod));
    free(code);

    VkPipelineShaderStageRequiredSubgroupSizeCreateInfo rss = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_REQUIRED_SUBGROUP_SIZE_CREATE_INFO,
        .requiredSubgroupSize = 32,
    };
    VkComputePipelineCreateInfo cpci = {
        .sType = VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
        .stage = {
            .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
            .pNext = &rss,
            .flags = VK_PIPELINE_SHADER_STAGE_CREATE_REQUIRE_FULL_SUBGROUPS_BIT,
            .stage = VK_SHADER_STAGE_COMPUTE_BIT,
            .module = mod,
            .pName = "main",
        },
        .layout = c->pl,
    };
    VkPipeline pipe;
    CHECK_VK(vkCreateComputePipelines(c->dev, VK_NULL_HANDLE, 1, &cpci, NULL, &pipe));
    vkDestroyShaderModule(c->dev, mod, NULL);
    return pipe;
}

static bool uv_asymmetric_mode;
static bool uv_boundary_mode;
static void init_vulkan(Ctx *c, const char *base_spv, const char *cand_spv) {
    memset(c, 0, sizeof(*c));
    VkApplicationInfo app = { .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_3 };
    const char *inst_exts[] = { VK_EXT_DEBUG_UTILS_EXTENSION_NAME };
    VkInstanceCreateInfo ici = {
        .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
        .pApplicationInfo = &app,
        .enabledExtensionCount = 1,
        .ppEnabledExtensionNames = inst_exts,
    };
    CHECK_VK(vkCreateInstance(&ici, NULL, &c->inst));
    uint32_t n = 1;
    CHECK_VK(vkEnumeratePhysicalDevices(c->inst, &n, &c->pd));
    VkPhysicalDeviceProperties2 p2 = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2 };
    c->db_props.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DESCRIPTOR_BUFFER_PROPERTIES_EXT;
    p2.pNext = &c->db_props;
    vkGetPhysicalDeviceProperties2(c->pd, &p2);
    c->timestamp_period = p2.properties.limits.timestampPeriod;
    fprintf(stderr, "DEVICE: %s (timestampPeriod=%.3f ns, sampledImageDesc=%zu, storageImageDesc=%zu)\n",
            p2.properties.deviceName, c->timestamp_period,
            c->db_props.sampledImageDescriptorSize, c->db_props.storageImageDescriptorSize);
    vkGetPhysicalDeviceMemoryProperties(c->pd, &c->mem_props);

    float prio = 1.0f;
    VkDeviceQueueCreateInfo qci = {
        .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
        .queueFamilyIndex = 0, .queueCount = 1, .pQueuePriorities = &prio,
    };
    const char *exts[] = {
        VK_KHR_ACCELERATION_STRUCTURE_EXTENSION_NAME,
        VK_KHR_DEFERRED_HOST_OPERATIONS_EXTENSION_NAME,
        VK_KHR_RAY_QUERY_EXTENSION_NAME,
        VK_KHR_RAY_TRACING_POSITION_FETCH_EXTENSION_NAME,
        VK_KHR_SHADER_FLOAT_CONTROLS_EXTENSION_NAME,
        VK_EXT_DESCRIPTOR_BUFFER_EXTENSION_NAME,
    };
    VkPhysicalDeviceDescriptorBufferFeaturesEXT dbf = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DESCRIPTOR_BUFFER_FEATURES_EXT,
        .descriptorBuffer = VK_TRUE,
    };
    VkPhysicalDeviceRayTracingPositionFetchFeaturesKHR pf = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_RAY_TRACING_POSITION_FETCH_FEATURES_KHR,
        .pNext = &dbf, .rayTracingPositionFetch = VK_TRUE,
    };
    VkPhysicalDeviceRayQueryFeaturesKHR rq = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_RAY_QUERY_FEATURES_KHR,
        .pNext = &pf, .rayQuery = VK_TRUE,
    };
    VkPhysicalDeviceAccelerationStructureFeaturesKHR as = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ACCELERATION_STRUCTURE_FEATURES_KHR,
        .pNext = &rq, .accelerationStructure = VK_TRUE,
    };
    VkPhysicalDeviceVulkan13Features f13 = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES,
        .pNext = &as, .subgroupSizeControl = VK_TRUE, .computeFullSubgroups = VK_TRUE,
    };
    VkPhysicalDeviceVulkan12Features f12 = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES,
        .pNext = &f13,
        .bufferDeviceAddress = VK_TRUE,
        .bufferDeviceAddressCaptureReplay = VK_TRUE,
        .shaderFloat16 = VK_TRUE,
        .shaderInt8 = VK_TRUE,
        .storageBuffer8BitAccess = VK_TRUE,
        .scalarBlockLayout = VK_TRUE,
    };
    VkPhysicalDeviceVulkan11Features f11 = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_1_FEATURES,
        .pNext = &f12, .storageBuffer16BitAccess = VK_TRUE,
    };
    VkPhysicalDeviceFeatures2 f2 = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2,
        .pNext = &f11,
        .features = { .shaderInt64 = VK_TRUE, .shaderInt16 = VK_TRUE, .shaderFloat64 = VK_TRUE },
    };
    VkDeviceCreateInfo dci = {
        .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
        .pNext = &f2,
        .queueCreateInfoCount = 1, .pQueueCreateInfos = &qci,
        .enabledExtensionCount = 6, .ppEnabledExtensionNames = exts,
    };
    CHECK_VK(vkCreateDevice(c->pd, &dci, NULL, &c->dev));
    vkGetDeviceQueue(c->dev, 0, 0, &c->queue);

    c->pfnGetDescriptorEXT = (PFN_vkGetDescriptorEXT)vkGetDeviceProcAddr(c->dev, "vkGetDescriptorEXT");
    c->pfnSetDebugTag = (PFN_vkSetDebugUtilsObjectTagEXT)vkGetDeviceProcAddr(c->dev, "vkSetDebugUtilsObjectTagEXT");
    c->pfnBindUM = (PFN_vkBindUnifiedMemoryPENGVIN)vkGetDeviceProcAddr(c->dev, "vkBindUnifiedMemoryPENGVIN");
    if (!c->pfnSetDebugTag || !c->pfnBindUM) {
        fprintf(stderr, "ERROR: missing vkSetDebugUtilsObjectTagEXT or vkBindUnifiedMemoryPENGVIN\n");
        exit(1);
    }
    c->pfnCreateAS = (PFN_vkCreateAccelerationStructureKHR)vkGetDeviceProcAddr(c->dev, "vkCreateAccelerationStructureKHR");
    c->pfnDestroyAS = (PFN_vkDestroyAccelerationStructureKHR)vkGetDeviceProcAddr(c->dev, "vkDestroyAccelerationStructureKHR");
    c->pfnGetASBuildSizes = (PFN_vkGetAccelerationStructureBuildSizesKHR)vkGetDeviceProcAddr(c->dev, "vkGetAccelerationStructureBuildSizesKHR");
    c->pfnCmdBuildAS = (PFN_vkCmdBuildAccelerationStructuresKHR)vkGetDeviceProcAddr(c->dev, "vkCmdBuildAccelerationStructuresKHR");
    c->pfnGetASAddr = (PFN_vkGetAccelerationStructureDeviceAddressKHR)vkGetDeviceProcAddr(c->dev, "vkGetAccelerationStructureDeviceAddressKHR");

    VkCommandPoolCreateInfo cpci = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
        .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
    };
    CHECK_VK(vkCreateCommandPool(c->dev, &cpci, NULL, &c->pool));
    VkCommandBufferAllocateInfo cbai = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
        .commandPool = c->pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1,
    };
    CHECK_VK(vkAllocateCommandBuffers(c->dev, &cbai, &c->cmd));
    VkFenceCreateInfo fci = { .sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO };
    CHECK_VK(vkCreateFence(c->dev, &fci, NULL, &c->fence));
    VkQueryPoolCreateInfo qpci = {
        .sType = VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO,
        .queryType = VK_QUERY_TYPE_TIMESTAMP, .queryCount = 4,
    };
    CHECK_VK(vkCreateQueryPool(c->dev, &qpci, NULL, &c->qpool));

    init_identity_space(c);
    alloc_identity_region(c, ARENA_VA, ARENA_SIZE, &c->arena_mem, (void **)&c->arena, &c->arena_va);
    memset(c->arena, 0, ARENA_SIZE);

    alloc_identity_as_buffer(c, AS_VA, AS_SIZE);
    memset(c->as_mem_ptr, 0, AS_SIZE);

    alloc_identity_region(c, RQ_PAGE_VA, RQ_PAGE_SZ, &c->rq_mem, (void **)&c->rq_page, &c->rq_va);
    memset(c->rq_page, 0, RQ_PAGE_SZ);

    VkPushConstantRange pcr = { .stageFlags = VK_SHADER_STAGE_COMPUTE_BIT, .offset = 0, .size = 256 };
    VkPipelineLayoutCreateInfo plci = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
        .pushConstantRangeCount = 1, .pPushConstantRanges = &pcr,
    };
    CHECK_VK(vkCreatePipelineLayout(c->dev, &plci, NULL, &c->pl));
    c->pipe_base = load_pipeline(c, base_spv);
    c->pipe_cand = load_pipeline(c, cand_spv);

    create_host_image(c, &c->img_280, IMG_W, IMG_H, VK_FORMAT_R32_UINT, 4, true);
    create_host_image(c, &c->img_140, IMG_W, IMG_H, VK_FORMAT_R32_SFLOAT, 4, true);
    create_host_image(c, &c->img_220, IMG_W, IMG_H, VK_FORMAT_R32_UINT, 4, true);
    create_host_image(c, &c->img_240, IMG_W, IMG_H, VK_FORMAT_R32G32B32A32_UINT, 16, true);
    create_host_image(c, &c->img_260, IMG_W, IMG_H, VK_FORMAT_R32_UINT, 4, true);
    create_host_image(c, &c->img_120, IMG_W, IMG_H, VK_FORMAT_R8G8B8A8_UNORM, 4, true);
    create_host_image(c, &c->img_100, IMG_W, IMG_H, VK_FORMAT_R32_SFLOAT, 4, false);
    create_host_image(c, &c->img_bc0, IMG_W, IMG_H, VK_FORMAT_R32_SFLOAT, 4, false);
    create_host_image(c, &c->img_840, IMG_W, IMG_H, VK_FORMAT_R32G32_SFLOAT, 8, false);
    create_host_image(c, &c->img_fa0, IMG_W, IMG_H, VK_FORMAT_R32_SFLOAT, 4, true);
    create_host_image(c, &c->img_980, IMG_W, IMG_H, VK_FORMAT_R32_SFLOAT, 4, true);
    create_host_image(c, &c->img_alpha0, ALPHA_TEX_W, ALPHA_TEX_H, VK_FORMAT_R8G8B8A8_UNORM, 4, false);
    create_host_image(c, &c->img_alpha1, ALPHA_TEX_W, ALPHA_TEX_H, VK_FORMAT_R8G8B8A8_UNORM, 4, false);

    // Populate alpha textures:
    // alpha0: all alpha = 230 (~0.90) -> passes alpha test
    // alpha1: checkerboard alpha = 10 (~0.04) vs 200 (~0.78) -> mixed reject/pass
    for (uint32_t y = 0; y < ALPHA_TEX_H; y++) {
        uint8_t *r0 = (uint8_t *)c->img_alpha0.mapped + y * c->img_alpha0.row_pitch;
        uint8_t *r1 = (uint8_t *)c->img_alpha1.mapped + y * c->img_alpha1.row_pitch;
        for (uint32_t x = 0; x < ALPHA_TEX_W; x++) {
            r0[4 * x + 0] = 128; r0[4 * x + 1] = 128; r0[4 * x + 2] = 128; r0[4 * x + 3] = 230;
            bool hi = uv_asymmetric_mode ? ((3u*x + y) & 7u) < 3u : ((x + y) & 1u) != 0u;
            r1[4 * x + 0] = 64; r1[4 * x + 1] = 192; r1[4 * x + 2] = 96; r1[4 * x + 3] = hi ? 200 : 10;
        }
    }

    // Build BLASes + TLASes and transition images to GENERAL in one command buffer.
    c->as_cursor = OFF_AS_START;
    VkCommandBufferBeginInfo cbbi = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO };
    CHECK_VK(vkBeginCommandBuffer(c->cmd, &cbbi));

    HostImage *all_imgs[] = {
        &c->img_280, &c->img_140, &c->img_220, &c->img_240, &c->img_260,
        &c->img_120, &c->img_100, &c->img_bc0, &c->img_840, &c->img_fa0, &c->img_980,
        &c->img_alpha0, &c->img_alpha1,
    };
    for (size_t i = 0; i < sizeof(all_imgs) / sizeof(all_imgs[0]); i++)
        transition_image_general(c, all_imgs[i]);

    // BLAS 0: 2 opaque geometries with BOTH front & back winding (so +z and -z rays both hit cleanly!)
    // Exact z=5.0 flat quad for geom 0 so FP16 boundary sweep on y==0 hits at exact target distances!
    Tri blas0_tris[8] = {
        // geom 0: z = 5.0 (front-facing from -z: normal (0,0,-1) -> CCW from -z is (v0,v2,v1))
        { { { -40.0f, -40.0f,  5.0f }, {  40.0f,  40.0f,  5.0f }, {  40.0f, -40.0f,  5.0f } } },
        { { { -40.0f, -40.0f,  5.0f }, { -40.0f,  40.0f,  5.0f }, {  40.0f,  40.0f,  5.0f } } },
        // also facing +z (so rays from z>5 looking -z hit too)
        { { { -40.0f, -40.0f,  5.0f }, {  40.0f, -40.0f,  5.0f }, {  40.0f,  40.0f,  5.0f } } },
        { { { -40.0f, -40.0f,  5.0f }, {  40.0f,  40.0f,  5.0f }, { -40.0f,  40.0f,  5.0f } } },
        // geom 1: tilted plane around z = -8.0 (both windings)
        { { { -40.0f, -40.0f, -8.0f }, {  40.0f, -40.0f, -7.0f }, {  40.0f,  40.0f, -9.0f } } },
        { { { -40.0f, -40.0f, -8.0f }, {  40.0f,  40.0f, -9.0f }, { -40.0f,  40.0f, -8.5f } } },
        { { { -40.0f, -40.0f, -8.0f }, {  40.0f,  40.0f, -9.0f }, {  40.0f, -40.0f, -7.0f } } },
        { { { -40.0f, -40.0f, -8.0f }, { -40.0f,  40.0f, -8.5f }, {  40.0f,  40.0f, -9.0f } } },
    };
    uint32_t b0_cnt[2] = { 4, 4 };
    bool b0_opq[2] = { true, true };
    build_blas(c, 0, blas0_tris, 2, b0_cnt, b0_opq);

    // BLAS 1: 6 non-opaque geometries (front-facing from -z) for EVERY alpha-test / flag path!
    // Placed in different x/y quadrants at z=1.5..4.0 so some rays hit subsets & some hit all!
    Tri blas1_tris[12] = {
        // geom 0 (mat 4: alpha test + fixed_lod + swap winding + SNORM/float UV) at z=2.5, x < 0
        { { { -30.0f, -30.0f,  2.5f }, {   0.5f,  30.0f,  2.5f }, {   0.5f, -30.0f,  2.5f } } },
        { { { -30.0f, -30.0f,  2.5f }, { -30.0f,  30.0f,  2.5f }, {   0.5f,  30.0f,  2.5f } } },
        // geom 1 (mat 5: 0x1000 region_t) at z=1.5, y > -2
        { { { -30.0f,  -2.0f,  1.5f }, {  30.0f,  30.0f,  1.5f }, {  30.0f,  -2.0f,  1.5f } } },
        { { { -30.0f,  -2.0f,  1.5f }, { -30.0f,  30.0f,  1.5f }, {  30.0f,  30.0f,  1.5f } } },
        // geom 2 (mat 6: 0x800 instance_id) at z=3.2, x > -5
        { { {  -5.0f, -30.0f,  3.2f }, {  30.0f,  30.0f,  3.2f }, {  30.0f, -30.0f,  3.2f } } },
        { { {  -5.0f, -30.0f,  3.2f }, {  -5.0f,  30.0f,  3.2f }, {  30.0f,  30.0f,  3.2f } } },
        // geom 3 (mat 7: 0x10000 packed_hit low) at z=3.6, y < 5
        { { { -30.0f, -30.0f,  3.6f }, {  30.0f,   5.0f,  3.6f }, {  30.0f, -30.0f,  3.6f } } },
        { { { -30.0f, -30.0f,  3.6f }, { -30.0f,   5.0f,  3.6f }, {  30.0f,   5.0f,  3.6f } } },
        // geom 4 (mat 8 -> wait: let's put mat 11 = 0x200 mark on inst sbt=7 geom 4!) at z=2.0, x > 0
        { { {   0.0f, -30.0f,  2.0f }, {  30.0f,  30.0f,  2.0f }, {  30.0f, -30.0f,  2.0f } } },
        { { {   0.0f, -30.0f,  2.0f }, {   0.0f,  30.0f,  2.0f }, {  30.0f,  30.0f,  2.0f } } },
        // geom 5 (mat 12: 0x20000 packed_hit bit 31!) at z=3.9, x > 1
        { { {   1.0f, -30.0f,  3.9f }, {  30.0f,  30.0f,  3.9f }, {  30.0f, -30.0f,  3.9f } } },
        { { {   1.0f, -30.0f,  3.9f }, {   1.0f,  30.0f,  3.9f }, {  30.0f,  30.0f,  3.9f } } },
    };
    uint32_t b1_cnt[6] = { 2, 2, 2, 2, 2, 2 };
    bool b1_opq[6] = { false, false, false, false, false, false };
    build_blas(c, 1, blas1_tris, 6, b1_cnt, b1_opq);

    // BLAS 2: Far dome / large walls at z = +80, -80 (both windings, opaque + non-opaque)
    Tri blas2_tris[8] = {
        { { { -200.0f, -200.0f,  80.0f }, {  200.0f,  200.0f,  78.0f }, {  200.0f, -200.0f,  82.0f } } },
        { { { -200.0f, -200.0f,  80.0f }, { -200.0f,  200.0f,  81.0f }, {  200.0f,  200.0f,  78.0f } } },
        { { { -200.0f, -200.0f, -80.0f }, {  200.0f, -200.0f, -81.0f }, {  200.0f,  200.0f, -79.0f } } },
        { { { -200.0f, -200.0f, -80.0f }, {  200.0f,  200.0f, -79.0f }, { -200.0f,  200.0f, -80.0f } } },
        // geom 1: non-opaque far alpha at z=60
        { { { -200.0f, -200.0f,  60.0f }, {  200.0f,  200.0f,  60.0f }, {  200.0f, -200.0f,  60.0f } } },
        { { { -200.0f, -200.0f,  60.0f }, { -200.0f,  200.0f,  60.0f }, {  200.0f,  200.0f,  60.0f } } },
        { { { -200.0f, -200.0f, -60.0f }, {  200.0f, -200.0f, -60.0f }, {  200.0f,  200.0f, -60.0f } } },
        { { { -200.0f, -200.0f, -60.0f }, {  200.0f,  200.0f, -60.0f }, { -200.0f,  200.0f, -60.0f } } },
    };
    uint32_t b2_cnt[2] = { 4, 4 };
    bool b2_opq[2] = { true, false };
    build_blas(c, 2, blas2_tris, 2, b2_cnt, b2_opq);

    // BLAS 3: Visibility blocker (Walk 7 uses flags=2 = gl_RayFlagsNoOpaqueEXT, so ALL hits are non-opaque!
    // Front-facing non-opaque updates near_nonopaque; back-facing non-opaque confirms committed vis_t!)
    Tri blas3_tris[6] = {
        // front-facing from -z at z = 4.2 (sets near_nonopaque ~ 4.2 - oz) on x < 2
        { { { -40.0f, -40.0f,  4.2f }, {   2.0f,  40.0f,  4.2f }, {   2.0f, -40.0f,  4.2f } } },
        { { { -40.0f, -40.0f,  4.2f }, { -40.0f,  40.0f,  4.2f }, {   2.0f,  40.0f,  4.2f } } },
        // back-facing from -z at z = 5.3 (confirms vis_t ~ 5.3 - oz < out_dist + 1.5!)
        { { { -40.0f, -40.0f,  5.3f }, {  40.0f, -40.0f,  5.3f }, {  40.0f,  40.0f,  5.3f } } },
        { { { -40.0f, -40.0f,  5.3f }, {  40.0f,  40.0f,  5.3f }, { -40.0f,  40.0f,  5.3f } } },
        // back-facing from +z at z = -8.2 (for -z rays)
        { { { -40.0f, -40.0f, -8.2f }, {  40.0f,  40.0f, -8.2f }, {  40.0f, -40.0f, -8.2f } } },
        { { { -40.0f, -40.0f, -8.2f }, { -40.0f,  40.0f, -8.2f }, {  40.0f,  40.0f, -8.2f } } },
    };
    uint32_t b3_cnt[1] = { 6 };
    bool b3_opq[1] = { false };
    build_blas(c, 3, blas3_tris, 1, b3_cnt, b3_opq);

    // Barrier between BLAS builds and TLAS builds
    VkMemoryBarrier mb = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        .srcAccessMask = VK_ACCESS_ACCELERATION_STRUCTURE_WRITE_BIT_KHR,
        .dstAccessMask = VK_ACCESS_ACCELERATION_STRUCTURE_READ_BIT_KHR,
    };
    vkCmdPipelineBarrier(c->cmd,
        VK_PIPELINE_STAGE_ACCELERATION_STRUCTURE_BUILD_BIT_KHR,
        VK_PIPELINE_STAGE_ACCELERATION_STRUCTURE_BUILD_BIT_KHR,
        0, 1, &mb, 0, NULL, 0, NULL);

    VkTransformMatrixKHR id_mat = {{{ 1,0,0,0 }, { 0,1,0,0 }, { 0,0,1,0 }}};
    VkTransformMatrixKHR rot_mat = {{{ 0.8660254f, -0.5f, 0.0f, 0.25f },
                                     { 0.5f, 0.8660254f, 0.0f, -0.5f },
                                     { 0.0f, 0.0f, 1.0f, 0.1f }}};

    // Near TLAS: 3 instances (solid opaque, non-opaque alpha/flags, rotated solid)
    VkAccelerationStructureInstanceKHR near_insts[3];
    memset(near_insts, 0, sizeof(near_insts));
    near_insts[0].transform = id_mat;
    near_insts[0].instanceCustomIndex = 0x800005u; // bit 23 set (allows alpha test in fixed_threshold)
    near_insts[0].mask = 0xffu;
    near_insts[0].instanceShaderBindingTableRecordOffset = 2u; // mat 2, 3
    near_insts[0].accelerationStructureReference = c->blas_va[0];

    near_insts[1].transform = id_mat;
    near_insts[1].instanceCustomIndex = 0x800007u; // custom idx 7, bit 23 set
    near_insts[1].mask = 0xffu;
    near_insts[1].instanceShaderBindingTableRecordOffset = 4u; // mat 4, 5, 6, 7
    near_insts[1].accelerationStructureReference = c->blas_va[1];

    near_insts[2].transform = rot_mat;
    near_insts[2].instanceCustomIndex = 0x00000bu;
    near_insts[2].mask = 0x10u; // hit by mask 0xd5 (view!=2) only, missed by 0xc5 (view==2)!
    near_insts[2].instanceShaderBindingTableRecordOffset = 11u; // mat 11 (zero VC), 12 (fallback RGB9E5)
    near_insts[2].accelerationStructureReference = c->blas_va[0];
    build_tlas(c, near_insts, 3, &c->tlas_near, &c->tlas_near_va);

    // Far TLAS: 2 instances
    VkAccelerationStructureInstanceKHR far_insts[2];
    memset(far_insts, 0, sizeof(far_insts));
    far_insts[0].transform = id_mat;
    far_insts[0].instanceCustomIndex = 0x800013u;
    far_insts[0].mask = 0xffu;
    far_insts[0].instanceShaderBindingTableRecordOffset = 10u; // mat 10, 11
    far_insts[0].accelerationStructureReference = c->blas_va[2];

    far_insts[1].transform = rot_mat;
    far_insts[1].instanceCustomIndex = 0x800003u;
    far_insts[1].mask = 0xffu;
    far_insts[1].instanceShaderBindingTableRecordOffset = 4u;
    far_insts[1].accelerationStructureReference = c->blas_va[1];
    build_tlas(c, far_insts, 2, &c->tlas_far, &c->tlas_far_va);

    // Visibility TLAS: 1 instance
    VkAccelerationStructureInstanceKHR vis_insts[1];
    memset(vis_insts, 0, sizeof(vis_insts));
    vis_insts[0].transform = id_mat;
    vis_insts[0].instanceCustomIndex = 1u;
    vis_insts[0].mask = 0xffu;
    vis_insts[0].instanceShaderBindingTableRecordOffset = 0u;
    vis_insts[0].accelerationStructureReference = c->blas_va[3];
    build_tlas(c, vis_insts, 1, &c->tlas_vis, &c->tlas_vis_va);

    CHECK_VK(vkEndCommandBuffer(c->cmd));
    VkSubmitInfo si = { .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &c->cmd };
    CHECK_VK(vkQueueSubmit(c->queue, 1, &si, c->fence));
    CHECK_VK(vkWaitForFences(c->dev, 1, &c->fence, VK_TRUE, UINT64_MAX));
    CHECK_VK(vkResetFences(c->dev, 1, &c->fence));

    fprintf(stderr, "TLAS VAs: near=0x%llx far=0x%llx vis=0x%llx\n",
            (unsigned long long)c->tlas_near_va,
            (unsigned long long)c->tlas_far_va,
            (unsigned long long)c->tlas_vis_va);
}

static void write_u32(Ctx *c, uint32_t off, uint32_t val) {
    memcpy(c->arena + off, &val, 4);
}
static void write_f32(Ctx *c, uint32_t off, float val) {
    uint32_t u = f2u(val);
    memcpy(c->arena + off, &u, 4);
}

// Build a compressed index buffer at `off` for up to 16 triangles using valid format:
//   header[0] = 1 (runs = ((1 << 4) & 0x1ffff0) | 12 = 28)
//   header[1] = 16 (start_base = (16 << 2) + 28 = 92)
//   part[0] at offset 12: part_x = 0, part_y = 0 -> start = 92
//   runs at offset 28 + 4*prim: run encodes 3 local offsets (0,1,2) -> (0) | (1<<7) | (2<<14)
//   uint16 indices at offset 92: [0, 1, 2, ...]
static void init_compressed_indices(Ctx *c, uint32_t off, uint16_t i0, uint16_t i1, uint16_t i2) {
    write_u32(c, off + 0, 1u);
    write_u32(c, off + 4, 16u);
    write_u32(c, off + 12, 0u);
    write_u32(c, off + 16, 0u);
    uint32_t run = (0u << 21) | (0u) | (1u << 7) | (2u << 14);
    for (uint32_t p = 0; p < 16; p++) write_u32(c, off + 28 + 4 * p, run);
    uint16_t idx[4] = { i0, i1, i2, 0 };
    memcpy(c->arena + off + 92, idx, sizeof(idx));
}

static void setup_static_tables(Ctx *c) {
    // Compressed & direct index buffers
    init_compressed_indices(c, OFF_IDX_COMP_0, 0, 1, 2);
    init_compressed_indices(c, OFF_IDX_COMP_1, 2, 0, 1);
    for (uint32_t i = 0; i < 64; i++) write_u32(c, OFF_IDX_DIRECT + 4 * i, i % 6u);

    // UV buffer 0: float2 format (form & 15 == 2, stride = 8 -> (8 << 3) = 64, base = 128 -> (128 << 7))
    write_u32(c, OFF_UV_FLOAT + 12, 2u | (8u << 3) | (128u << 7));
    float fuvs[6][2] = { {0.1f, 0.1f}, {0.9f, 0.15f}, {0.5f, 0.85f}, {0.2f, 0.7f}, {0.8f, 0.8f}, {0.3f, 0.3f} };
    memcpy(c->arena + OFF_UV_FLOAT + 128, fuvs, sizeof(fuvs));

    // UV buffer 1: SNORM16 format (form & 15 == 1, stride = 4 -> (4 << 3), base = 128 -> (128 << 7), scale at 0x7c)
    write_u32(c, OFF_UV_SNORM + 12, 1u | (4u << 3) | (128u << 7));
    write_f32(c, OFF_UV_SNORM + 0x7c, 1.5f);
    int16_t suvs[6][2] = { {3000, 4000}, {24000, 6000}, {12000, 26000}, {-8000, 16000}, {20000, -12000}, {9000, 9000} };
    memcpy(c->arena + OFF_UV_SNORM + 128, suvs, sizeof(suvs));

    // Vertex color buffer: signed RGB9E5 words
    uint32_t vcs[16] = {
        0x78102040u, 0x80241081u, 0x70084210u, 0x68306020u,
        0x7c040802u, 0x74182430u, 0x840c1408u, 0x6c201040u,
        0x78112233u, 0x80020406u, 0x72123456u, 0x7a010203u,
        0x6a080402u, 0x88100804u, 0x7614283cu, 0x7e0a141eu,
    };
    memcpy(c->arena + OFF_VC_BUF, vcs, sizeof(vcs));

    // Bindless descriptor heap at OFF_BINDLESS (each entry is 32 B):
    // 1: compressed index 0 (raw)
    // 2: compressed index 1 (raw)
    // 3: direct index (typed R32_UINT)
    // 4: float UV buffer (raw)
    // 5: snorm16 UV buffer (raw)
    // 6: vertex color buffer (typed R32_UINT)
    // 10: alpha0 texture (T# SRV)
    // 11: alpha1 texture (T# SRV)
    uint32_t *bl = (uint32_t *)(c->arena + OFF_BINDLESS);
    encode_raw_vsharp(bl + 1 * 8, c->arena_va + OFF_IDX_COMP_0, 16384);
    encode_raw_vsharp(bl + 2 * 8, c->arena_va + OFF_IDX_COMP_1, 16384);
    encode_typed_vsharp(bl + 3 * 8, c->arena_va + OFF_IDX_DIRECT, 64, 4, 20, dst_sel_x001());
    encode_raw_vsharp(bl + 4 * 8, c->arena_va + OFF_UV_FLOAT, 16384);
    encode_raw_vsharp(bl + 5 * 8, c->arena_va + OFF_UV_SNORM, 16384);
    encode_typed_vsharp(bl + 6 * 8, c->arena_va + OFF_VC_BUF, 16, 4, 20, dst_sel_x001());
    memcpy(bl + 10 * 8, c->img_alpha0.tsharp_srv, 32);
    memcpy(bl + 11 * 8, c->img_alpha1.tsharp_srv, 32);

    // Materials table at OFF_MATERIALS (stride 0x74 = 116 B):
    // Fill 16 materials exercising every flag combination:
    for (uint32_t m = 0; m < 16; m++) {
        uint32_t base = OFF_MATERIALS + m * 0x74u;
        uint32_t w0 = 0u, w1 = 0u;
        uint32_t idx_slot = (m & 1u) ? 2u : 1u;
        uint32_t uv_slot = (m & 1u) ? 5u : 4u;
        uint32_t vc_slot = 6u;
        uint32_t vc_y = (m == 3) ? 0u : 0x80000000u; // mat 3 uses direct index, others compressed
        uint32_t img_slot = (m == 4) ? 11u : 10u;
        float thresh = 0.25f;
        if (m == 2) { w0 = 1u; w1 = 0x200u; }                 // solid, feedback bit 0 + w1 0x200
        if (m == 3) { w0 = 0u; w1 = 0u; idx_slot = 3u; }      // solid, direct index VC
        if (m == 4) { w0 = 3u; w1 = 0x40u; thresh = 0.5f; }   // alpha test + fixed_lod (w0&7==3) + swap winding (w1&0x40)
        if (m == 5) { w0 = 0x1000u; }                         // region_t (fixed_threshold)
        if (m == 6) { w0 = 0x800u; }                          // instance_id
        if (m == 7) { w0 = 0x10000u; }                        // packed_hit (bit 16)
        if (m == 8) { w0 = 0x200u; }                          // mark (water/plane -> call #1 markIrradianceProbe!)
        if (m == 9) { w0 = 0x20000u; }                        // packed_hit (bit 17 -> bit 31 of packed_hit!)
        if (m == 10) { w0 = 0u; w1 = 0x200u; vc_slot = 0u; }  // far solid, fallback VC, feedback
        if (m == 11) { w0 = 0u; w1 = 0x100u; }                // zero VC (mat_w1 & 0x130)
        if (m == 12) { w0 = 0u; w1 = 0x8u; }                  // fallback RGB9E5 (mat_w1 & 8)
        write_u32(c, base + 0, w0);
        write_u32(c, base + 4, w1);
        write_u32(c, base + 12, idx_slot);
        write_u32(c, base + 16, uv_slot);
        write_u32(c, base + 20, vc_slot);
        write_u32(c, base + 24, vc_y);
        write_u32(c, base + 28, 1u); // vc_desc.z
        write_u32(c, base + 32, 2u); // vc_desc.w
        write_u32(c, base + 52, img_slot);
        write_f32(c, base + 68, 1.0f); // placing.x
        write_f32(c, base + 72, 1.0f); // placing.y
        write_f32(c, base + 76, 0.0f); // placing.z
        write_f32(c, base + 80, 0.0f); // placing.w
        write_f32(c, base + 84, thresh);
        write_u32(c, base + 88, 0x78142805u); // fallback RGB9E5
    }

    // Planes buffer (half floats at planes[mark << 2])
    for (uint32_t i = 0; i < 64; i++) {
        write_u32(c, OFF_PLANES + i * 4, (uint32_t)f32_to_f16(-2.5f + 0.5f * (float)(i & 7u)));
    }

    // Instance buffers (near & far, stride 64, flags at +48) and object buffer (stride 0x44, w0 at +24)
    for (uint32_t i = 0; i < 64; i++) {
        uint32_t flags = 0x40000000u | ((i & 31u) << 10);
        write_u32(c, OFF_INST_NEAR + i * 64 + 48, flags);
        write_u32(c, OFF_INST_FAR  + i * 64 + 48, flags | (1u << 10));
        write_u32(c, OFF_OBJ_BUF   + i * 0x44u + 24, 0xdead0000u + i);
    }

    // CB320: Irradiance cache cascade parameters + near sphere radius (0x7c8)
    write_f32(c, OFF_CB320 + 0x7c8u, 15.0f); // radius = 15.0
    write_u32(c, OFF_CB320 + 0x730u, 3u);    // 3 cascades
    write_u32(c, OFF_CB320 + 0x58cu, 16u);   // dims.x = 16
    write_u32(c, OFF_CB320 + 0x590u, 8u);    // dims.y = 8
    // Cascade 0: scale 0.05, bias 0
    write_f32(c, OFF_CB320 + 0x634u, 0.0f);
    write_f32(c, OFF_CB320 + 0x638u, 0.0f);
    write_f32(c, OFF_CB320 + 0x63cu, 0.0f);
    write_f32(c, OFF_CB320 + 0x640u, 0.05f);
    write_f32(c, OFF_CB320 + 0x690u, 0.05f);
    // Cascade 1: scale 0.015
    write_f32(c, OFF_CB320 + 0x644u, 0.0f);
    write_f32(c, OFF_CB320 + 0x648u, 0.0f);
    write_f32(c, OFF_CB320 + 0x64cu, 0.0f);
    write_f32(c, OFF_CB320 + 0x650u, 0.015f);
    write_f32(c, OFF_CB320 + 0x6a0u, 0.015f);
    // Cascade 2: scale 0.004
    write_f32(c, OFF_CB320 + 0x654u, 0.0f);
    write_f32(c, OFF_CB320 + 0x658u, 0.0f);
    write_f32(c, OFF_CB320 + 0x65cu, 0.0f);
    write_f32(c, OFF_CB320 + 0x660u, 0.004f);
    write_f32(c, OFF_CB320 + 0x6b0u, 0.004f);

    // CB1080 & CB380 (alt depth sky & water)
    write_f32(c, OFF_CB1080 + 0xb14u, 1.0f);
    write_f32(c, OFF_CB1080 + 0x930u, 123.5f);
    write_f32(c, OFF_CB380  + 0x370u, 42.25f);

    // CBCAM: camera basis + depth linearization
    write_f32(c, OFF_CBCAM + 0x08u, 0.5f);  // zparams.x
    write_f32(c, OFF_CBCAM + 0x0cu, 0.01f); // zparams.y
    write_f32(c, OFF_CBCAM + 0x10u, 0.8f);  // cam0.x
    write_f32(c, OFF_CBCAM + 0x14u, 0.0f);  // cam0.y
    write_f32(c, OFF_CBCAM + 0x18u, 0.0f);  // cam0.z
    write_f32(c, OFF_CBCAM + 0x1cu, 0.0f);  // cam0.w
    write_f32(c, OFF_CBCAM + 0x20u, 0.8f);  // cam1.x
    write_f32(c, OFF_CBCAM + 0x24u, 0.0f);  // cam1.y
    write_f32(c, OFF_CBCAM + 0x28u, 0.0f);  // cam1.z
    write_f32(c, OFF_CBCAM + 0x2cu, 0.0f);  // cam1.w
    write_f32(c, OFF_CBCAM + 0x30u, 1.0f);  // cam_z2
    write_f32(c, OFF_CBCAM + 0x44u, (float)IMG_W);
    write_f32(c, OFF_CBCAM + 0x48u, (float)IMG_H);
    write_f32(c, OFF_CBCAM + 0x4cu, 1.0f / (float)IMG_W);
    write_f32(c, OFF_CBCAM + 0x50u, 1.0f / (float)IMG_H);

    // CB2A0: view-projection matrix (maps world z > 0 into screen [0,1]x[0,1]) + z_bias
    write_f32(c, OFF_CB2A0 + 0xc8u, 0.25f); // z_bias
    // Simple perspective: clip = (0.8*x, 0.8*y, 0.5, z) -> ndc_x = 0.8*x/z, ndc_z = 0.5/z > 0
    write_f32(c, OFF_CB2A0 + 0x160u, 0.8f); write_f32(c, OFF_CB2A0 + 0x164u, 0.0f); write_f32(c, OFF_CB2A0 + 0x168u, 0.0f); write_f32(c, OFF_CB2A0 + 0x16cu, 0.0f);
    write_f32(c, OFF_CB2A0 + 0x170u, 0.0f); write_f32(c, OFF_CB2A0 + 0x174u, 0.8f); write_f32(c, OFF_CB2A0 + 0x178u, 0.0f); write_f32(c, OFF_CB2A0 + 0x17cu, 0.0f);
    write_f32(c, OFF_CB2A0 + 0x180u, 0.0f); write_f32(c, OFF_CB2A0 + 0x184u, 0.0f); write_f32(c, OFF_CB2A0 + 0x188u, 0.0f); write_f32(c, OFF_CB2A0 + 0x18cu, 1.0f);
    write_f32(c, OFF_CB2A0 + 0x190u, 0.0f); write_f32(c, OFF_CB2A0 + 0x194u, 0.0f); write_f32(c, OFF_CB2A0 + 0x198u, 0.5f); write_f32(c, OFF_CB2A0 + 0x19cu, 0.0f);

    // CB1020: per-view widths, alpha limits, thresholds, bin IDs
    for (uint32_t v = 0; v < 3; v++) {
        write_f32(c, OFF_CB1020 + v * 16 + 0, (float)IMG_W);
        write_f32(c, OFF_CB1020 + v * 16 + 4, (float)IMG_H);
        write_f32(c, OFF_CB1020 + v * 16 + 8, 1.0f / (float)IMG_W);
        write_f32(c, OFF_CB1020 + v * 16 + 12, 1.0f / (float)IMG_H);
        write_f32(c, OFF_CB1020 + 0x30u + v * 16 + 0, (float)IMG_W);
        write_f32(c, OFF_CB1020 + 0x30u + v * 16 + 4, (float)IMG_H);
        write_f32(c, OFF_CB1020 + 0x30u + v * 16 + 8, 0.05f); // border at 56 + v*16
        write_u32(c, OFF_CB1020 + 0x200u + v * 16 + 0, 1u);   // j_off.x
        write_u32(c, OFF_CB1020 + 0x200u + v * 16 + 4, 0u);   // j_off.y
        // cfg_word at 0x2c4 + v*4: lim_hi=4, lim_lo=2, range_f16=20.0
        uint32_t cfg = 4u | (2u << 8) | ((uint32_t)f32_to_f16(20.0f) << 16);
        write_u32(c, OFF_CB1020 + 0x2c4u + v * 4, cfg);
    }
    write_f32(c, OFF_CB1020 + 0x0acu, 0.005f); // spread view 0
    write_f32(c, OFF_CB1020 + 0x170u, 0.008f); // spread view 1
    write_f32(c, OFF_CB1020 + 0x278u, 0.012f); // spread view 2
    write_u32(c, OFF_CB1020 + 0x180u, 0x0du);  // frame_seed
    write_u32(c, OFF_CB1020 + 0x1acu, 512u);   // BVH visit limit (cap)
    write_u32(c, OFF_CB1020 + 0x268u, 0x7u);   // alpha-test view mask (views 0,1,2 enabled)
    write_u32(c, OFF_CB1020 + 0x270u, 77u);    // miss bin_b
    write_u32(c, OFF_CB1020 + 0x2a8u, 0u);     // disocclusion check enabled
    write_u32(c, OFF_CB1020 + 0x2c0u, 0x2u);   // top_cat mask (view 1 -> bin_b, view 0/2 -> bin_a)
    write_f32(c, OFF_CB1020 + 0x2d0u, 1.5f);   // vis_tol.x
    write_f32(c, OFF_CB1020 + 0x2d4u, 2.5f);   // vis_tol.y
    write_u32(c, OFF_CB1020 + 0x2f0u, 88u);    // screen-space bin_b
    write_f32(c, OFF_CB1020 + 0x2fcu, 0.75f);  // ss_rand threshold
    write_f32(c, OFF_CB1020 + 0x304u, 0.02f);  // disocc depth bias
    write_u32(c, OFF_CB1020 + 0x308u, 0x12345678u); // fb_w1

    // Wire Global Descriptor Table (user.sgpr[4])
    uint32_t *gd = (uint32_t *)(c->arena + OFF_GLOBAL_DESC);
    encode_structured_vsharp(gd + 0x020u / 4, c->arena_va + OFF_OBJ_BUF, 64, 0x44);
    encode_structured_vsharp(gd + 0x240u / 4, c->arena_va + OFF_MATERIALS, 64, 0x74);
    encode_structured_vsharp(gd + 0x280u / 4, c->arena_va + OFF_PLANES, 64, 4);
    encode_cbv_vsharp(gd + 0x320u / 4, c->arena_va + OFF_CB320, 4096);
    encode_cbv_vsharp(gd + 0x380u / 4, c->arena_va + OFF_CB380, 4096);
    memcpy(gd + 0x840u / 4, c->img_840.tsharp_srv, 32);
    memcpy(gd + 0x980u / 4, c->img_980.tsharp_uav, 32);
    memcpy(gd + 0xbc0u / 4, c->img_bc0.tsharp_srv, 32);
    memcpy(gd + 0xfa0u / 4, c->img_fa0.tsharp_uav, 32);
    encode_cbv_vsharp(gd + 0x1020u / 4, c->arena_va + OFF_CB1020, 4096);
    encode_cbv_vsharp(gd + 0x1080u / 4, c->arena_va + OFF_CB1080, 4096);

    // Wire Pass Descriptor Table (user.sgpr[5])
    uint32_t *pd = (uint32_t *)(c->arena + OFF_PASS_DESC);
    encode_structured_vsharp(pd + 0x000u / 4, c->arena_va + OFF_INST_FAR, 64, 64);
    encode_raw_vsharp(pd + 0x020u / 4, c->tlas_far_va, 256);
    encode_typed_vsharp(pd + 0x040u / 4, c->arena_va + OFF_CHUNKS, 16384, 4, 20, dst_sel_x001());
    encode_typed_vsharp(pd + 0x060u / 4, c->arena_va + OFF_RAYS, 131072, 4, 20, dst_sel_x001());
    encode_raw_vsharp(pd + 0x080u / 4, c->tlas_near_va, 256);
    encode_structured_vsharp(pd + 0x0a0u / 4, c->arena_va + OFF_INST_NEAR, 64, 64);
    encode_cbv_vsharp(pd + 0x0c0u / 4, c->arena_va + OFF_CBCAM, 4096);
    encode_raw_vsharp(pd + 0x0e0u / 4, c->tlas_vis_va, 256);
    memcpy(pd + 0x100u / 4, c->img_100.tsharp_srv, 32);
    memcpy(pd + 0x120u / 4, c->img_120.tsharp_uav, 32);
    memcpy(pd + 0x140u / 4, c->img_140.tsharp_uav, 32);
    encode_typed_vsharp(pd + 0x160u / 4, c->arena_va + OFF_OUT_160, 16384, 4, 20, dst_sel_x001());
    encode_typed_vsharp(pd + 0x180u / 4, c->arena_va + OFF_OUT_180, 65536, 8, 71, dst_sel_xyzw());
    encode_raw_vsharp(pd + 0x1a0u / 4, c->arena_va + OFF_OUT_1A0, 65536);
    encode_typed_vsharp(pd + 0x1c0u / 4, c->arena_va + OFF_OUT_1C0, 131072, 4, 20, dst_sel_x001());
    encode_typed_vsharp(pd + 0x1e0u / 4, c->arena_va + OFF_OUT_1E0, 16384, 4, 20, dst_sel_x001());
    encode_typed_vsharp(pd + 0x200u / 4, c->arena_va + OFF_OUT_200, 524288, 4, 20, dst_sel_x001());
    memcpy(pd + 0x220u / 4, c->img_220.tsharp_uav, 32);
    memcpy(pd + 0x240u / 4, c->img_240.tsharp_uav, 32);
    memcpy(pd + 0x260u / 4, c->img_260.tsharp_uav, 32);
    memcpy(pd + 0x280u / 4, c->img_280.tsharp_uav, 32);
    encode_cbv_vsharp(pd + 0x2a0u / 4, c->arena_va + OFF_CB2A0, 4096);
}

static uint32_t pack_oct_normal(float nx, float ny, float nz) {
    float l1 = fabsf(nx) + fabsf(ny) + fabsf(nz);
    float x = nx / l1, y = ny / l1;
    if (nz < 0.0f) {
        float ox = x, oy = y;
        x = (1.0f - fabsf(oy)) * (ox >= 0.0f ? 1.0f : -1.0f);
        y = (1.0f - fabsf(ox)) * (oy >= 0.0f ? 1.0f : -1.0f);
    }
    uint32_t lo = (uint32_t)fminf(4095.0f, fmaxf(0.0f, roundf((x * 0.5f + 0.5f) * 4095.0f)));
    uint32_t hi = (uint32_t)fminf(4095.0f, fmaxf(0.0f, roundf((y * 0.5f + 0.5f) * 4095.0f)));
    return (lo & 0xfffu) | ((hi & 0xfffu) << 12);
}

static void populate_input_images(Ctx *c) {
    // Fill input images deterministically across 256x256 pixels to exercise every branch:
    for (uint32_t y = 0; y < IMG_H; y++) {
        uint32_t *r280 = (uint32_t *)((uint8_t *)c->img_280.mapped + y * c->img_280.row_pitch);
        float *r140 = (float *)((uint8_t *)c->img_140.mapped + y * c->img_140.row_pitch);
        uint8_t *r120 = (uint8_t *)c->img_120.mapped + y * c->img_120.row_pitch;
        float *r100 = (float *)((uint8_t *)c->img_100.mapped + y * c->img_100.row_pitch);
        float *rbc0 = (float *)((uint8_t *)c->img_bc0.mapped + y * c->img_bc0.row_pitch);
        float *r840 = (float *)((uint8_t *)c->img_840.mapped + y * c->img_840.row_pitch);
        float *rfa0 = (float *)((uint8_t *)c->img_fa0.mapped + y * c->img_fa0.row_pitch);
        float *r980 = (float *)((uint8_t *)c->img_980.mapped + y * c->img_980.row_pitch);

        for (uint32_t x = 0; x < IMG_W; x++) {
            uint32_t h = (x * 73856093u) ^ (y * 19349663u);
            // Normal pointing mostly -z or +z or oblique so rays hit near, far, miss, screen-space
            float nx = ((float)((h >> 0) & 255u) / 255.0f - 0.5f) * 1.4f;
            float ny = ((float)((h >> 8) & 255u) / 255.0f - 0.5f) * 1.4f;
            float nz = ((h & 0x10000u) ? -1.0f : 1.0f) * (0.4f + 0.6f * ((float)((h >> 17) & 127u) / 127.0f));
            uint32_t oct = pack_oct_normal(nx, ny, nz);

            // Top bits of v0: bit 31=1 (valid), bit 30 (top_cat), bit 29 (invalid), bit 27 (cat_bit27),
            // bit 26 (alt_depth enable), bit 25 (skip Walk 7)
            uint32_t top = 0x80000000u;
            if ((x & 7u) == 0u) top |= 0x40000000u; // top_cat
            if ((x & 3u) != 0u) top |= 0x08000000u; // cat_bit27 (allows alpha limit > 0)
            if ((y & 1u) == 0u) top |= 0x04000000u; // alt_depth enable
            if ((y & 7u) == 3u) top |= 0x10000000u; // skip Walk 7 (bit 28, 0x0ae64)
            if ((x == 1 && y == 1)) top = 0x00000000u; // invalid (v0 >= 0)
            if ((x == 2 && y == 1)) top = 0xa0000000u; // invalid (bit 29)
            if ((x == 3 && y == 1)) top = 0xffffffffu; // invalid (-1)
            r280[x] = (top == 0xffffffffu || top == 0u) ? top : (top | oct);

            // Depth: mix of near (0.5..10), direct-far (> 18), and extreme (> 500) + NaN on one pixel
            float d;
            switch ((x + y * 3u) & 7u) {
                case 0: case 1: case 2: d = 0.8f + 0.05f * (float)(x & 31u); break; // near
                case 3: case 4: d = 2.0f + 0.1f * (float)(y & 31u); break;          // near
                case 5: d = 22.0f + 0.5f * (float)(x & 15u); break;                 // direct_far (> radius 15)
                case 6: d = 550.0f; break;                                          // depth >= 500
                default: d = 1.2f; break;
            }
            if (x == 4 && y == 1) d = NAN;
            if (x == 5 && y == 1) d = INFINITY;
            r140[x] = d;

            // Dedicated FP16 boundary sweep on y == 0 (subnormal, min-normal 2^-14, RTNE ties):
            // Put surf_n = (0, 1, 0) on center-ish pixels (y==128, x==112..143) so view_dir ~ (0,0,+1)
            // -> ray_dir ~ (0,0,+1) hitting flat z=5.0 quad at exact tiny/boundary distances!
            if (y == 0 && x < 32) {
                // On y==0, ndc_y ~ +1 -> view_vec ~ (-0.8, +0.8, 1.0); reflect to pure +z!
                float ndc_x = ((float)x + 0.5f) * (2.0f / (float)IMG_W) - 1.0f;
                float ndc_y = 1.0f - ((float)y + 0.5f) * (2.0f / (float)IMG_H);
                float vx = 0.8f * ndc_x, vy = 0.8f * ndc_y, vz = 1.0f;
                float vl = sqrtf(vx * vx + vy * vy + vz * vz);
                vx /= vl; vy /= vl; vz /= vl;
                // Choose surf_n = normalize(view_dir - (0,0,1)) so reflection of view_dir is (0,0,+1)!
                uint32_t oct_z = pack_oct_normal(vx, vy, vz - 1.0f);
                r280[x] = 0x8c000000u | oct_z;
                static const float fp16_targets[16] = {
                    0.00001f,          // subnormal -> must flush to 0 (< 0x400)
                    0.0000600f,        // subnormal -> must flush to 0 (< 0x400)
                    0.00006103515625f, // exact 2^-14 (0x0400)
                    0.00006106500f,    // rounds to 0x0400
                    0.00006110000f,    // 0x0400 / 0x0401
                    1.00048828125f,    // 1.0 + 2^-11 (exact halfway -> ties to even 0x3c00)
                    1.00146484375f,    // 1.0 + 3*2^-11 (exact halfway -> ties to even 0x3c02)
                    1.0009765625f,     // 1.0 + 2^-10 (exact 0x3c01)
                    2.0009765625f,     // 2.0 + 2^-10 (halfway -> ties to even 0x4000)
                    2.0029296875f,     // 2.0 + 3*2^-10 (halfway -> ties to even 0x4002)
                    3.9990234375f,     // rounds up to 4.0 (0x4400)
                    4.998046875f,      // near 5.0
                    0.500244140625f,   // 0.5 + 2^-12 (halfway -> ties to even 0x3800)
                    0.500732421875f,   // 0.5 + 3*2^-12 (halfway -> ties to even 0x3802)
                    0.2501220703125f,  // 0.25 + 2^-13 (halfway)
                    0.0001220703125f,  // 2^-13
                };
                if (x < 16) {
                    float want_d = fp16_targets[x];
                    r140[x] = (5.0f - want_d) / (1.0f - u2f(0x3a03126fu));
                } else {
                    // Screen-space & alpha-test guaranteed hits (origin.z ~ 0.5..1.5, ray_dir=(0,0,+1))
                    r140[x] = 0.5f + 0.05f * (float)(x - 16);
                }
            }

            // GBuffer normal (UNORM8) pointing toward -z so gdot > 0 for +z rays
            uint32_t goct = pack_oct_normal(0.0f, 0.0f, -1.0f);
            r120[4 * x + 0] = (uint8_t)(goct & 0xffu);
            r120[4 * x + 1] = (uint8_t)((goct >> 8) & 0xffu);
            r120[4 * x + 2] = (uint8_t)((goct >> 16) & 0xffu);
            r120[4 * x + 3] = 255;

            // Screen-space depth (0xbc0): lin_d = 0.5 / (1.01 - 0.91) = 5.0 -> matches z=5.0 plane!
            rbc0[x] = ((x + y) & 1u) ? 0.91f : 0.70f;
            // Prev depth (0x100) & motion vectors (0x840): half match lin_d ~ 1.61 (view==0 ss_bin88 > 0!), half fail
            r100[x] = ((x & 1u) == 0u) ? 1.61f : 12.0f;
            r840[2 * x + 0] = ((x & 7u) == 5u) ? 500.0f : 0.0f;
            r840[2 * x + 1] = 0.0f;

            // Alt depth A (0xfa0) & B (0x980) covering all 3 branches:
            switch (x & 3u) {
                case 0: rfa0[x] = 0.0f; r980[x] = 0.0f; break;   // sky_d
                case 1: rfa0[x] = 0.3f; r980[x] = 0.6f; break;   // d_a < d_b
                default: rfa0[x] = 0.8f; r980[x] = 0.4f; break;  // d_a >= d_b
            }
        }
    }
}

static void reset_outputs(Ctx *c, uint32_t parts_off_mask) {
    // Fill writable outputs with deterministic sentinel patterns (not just 0!) so untouched
    // pixels/channels (especially pass[0x240].yzw!) prove bit-exact preservation.
    memset(c->arena + OFF_OUT_START, 0x5a, OFF_OUT_END - OFF_OUT_START);
    // Histograms start at 0 so atomicAdd results are clean counts
    memset(c->arena + OFF_OUT_160, 0, 65536);
    memset(c->arena + OFF_OUT_1E0, 0, 65536);

    for (uint32_t y = 0; y < IMG_H; y++) {
        uint32_t *r220 = (uint32_t *)((uint8_t *)c->img_220.mapped + y * c->img_220.row_pitch);
        uint32_t *r240 = (uint32_t *)((uint8_t *)c->img_240.mapped + y * c->img_240.row_pitch);
        uint32_t *r260 = (uint32_t *)((uint8_t *)c->img_260.mapped + y * c->img_260.row_pitch);
        for (uint32_t x = 0; x < IMG_W; x++) {
            r220[x] = 0x11223344u;
            r240[4 * x + 0] = 0xaaaaaaaau;
            r240[4 * x + 1] = 0xbbbb0000u | x;
            r240[4 * x + 2] = 0xcccc0000u | y;
            r240[4 * x + 3] = 0xdddd5555u;
            r260[x] = 0x55667788u;
        }
    }
    c->rq_page[0] = 0u;              // RQ_NULL_TLAS_COUNTER
    c->rq_page[16] = parts_off_mask; // RQ_PARTS_OFF (+64 bytes)
}

static double dispatch_once(Ctx *c, VkPipeline pipe, const uint32_t sgpr[64], uint32_t groups_x) {
    VkCommandBufferBeginInfo cbbi = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO };
    CHECK_VK(vkBeginCommandBuffer(c->cmd, &cbbi));
    vkCmdResetQueryPool(c->cmd, c->qpool, 0, 2);
    vkCmdBindPipeline(c->cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pipe);
    vkCmdPushConstants(c->cmd, c->pl, VK_SHADER_STAGE_COMPUTE_BIT, 0, 256, sgpr);
    vkCmdWriteTimestamp(c->cmd, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, c->qpool, 0);
    vkCmdDispatch(c->cmd, groups_x, 1, 1);
    vkCmdWriteTimestamp(c->cmd, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, c->qpool, 1);
    VkMemoryBarrier mb = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        .srcAccessMask = VK_ACCESS_SHADER_WRITE_BIT,
        .dstAccessMask = VK_ACCESS_HOST_READ_BIT,
    };
    vkCmdPipelineBarrier(c->cmd, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_HOST_BIT,
                         0, 1, &mb, 0, NULL, 0, NULL);
    CHECK_VK(vkEndCommandBuffer(c->cmd));
    VkSubmitInfo si = { .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &c->cmd };
    CHECK_VK(vkQueueSubmit(c->queue, 1, &si, c->fence));
    CHECK_VK(vkWaitForFences(c->dev, 1, &c->fence, VK_TRUE, UINT64_MAX));
    CHECK_VK(vkResetFences(c->dev, 1, &c->fence));
    uint64_t ts[2] = {0, 0};
    CHECK_VK(vkGetQueryPoolResults(c->dev, c->qpool, 0, 2, sizeof(ts), ts, sizeof(uint64_t),
                                   VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WAIT_BIT));
    return (double)(ts[1] - ts[0]) * (double)c->timestamp_period * 1e-6; // ms
}

typedef struct {
    uint8_t *buf_out;
    uint8_t *img220;
    uint8_t *img240;
    uint8_t *img260;
    uint32_t null_tlas_cnt;
} Snapshot;

static Snapshot take_snapshot(Ctx *c) {
    Snapshot s;
    size_t bsz = OFF_OUT_END - OFF_OUT_START;
    s.buf_out = malloc(bsz);
    memcpy(s.buf_out, c->arena + OFF_OUT_START, bsz);
    s.img220 = malloc(c->img_220.size); memcpy(s.img220, c->img_220.mapped, c->img_220.size);
    s.img240 = malloc(c->img_240.size); memcpy(s.img240, c->img_240.mapped, c->img_240.size);
    s.img260 = malloc(c->img_260.size); memcpy(s.img260, c->img_260.mapped, c->img_260.size);
    s.null_tlas_cnt = c->rq_page[0];
    return s;
}

static void free_snapshot(Snapshot *s) {
    free(s->buf_out); free(s->img220); free(s->img240); free(s->img260);
}

static size_t diff_region(const char *name, const uint8_t *a, const uint8_t *b, size_t n) {
    size_t diffs = 0;
    for (size_t i = 0; i < n; i += 4) {
        uint32_t wa, wb;
        memcpy(&wa, a + i, 4); memcpy(&wb, b + i, 4);
        if (wa != wb) {
            if (diffs < 8) {
                fprintf(stderr, "  MISMATCH %s +0x%zx (word %zu): base=0x%08x (%.6g) cand=0x%08x (%.6g)\n",
                        name, i, i / 4, wa, u2f(wa), wb, u2f(wb));
            }
            diffs++;
        }
    }
    if (diffs > 0) fprintf(stderr, "  -> %s total differing dwords: %zu\n", name, diffs);
    return diffs;
}

static size_t compare_snapshots(Ctx *c, const char *label, const Snapshot *a, const Snapshot *b) {
    size_t total = 0;
    total += diff_region("pass[0x200] main_words", a->buf_out + (OFF_OUT_200 - OFF_OUT_START),
                         b->buf_out + (OFF_OUT_200 - OFF_OUT_START), OFF_OUT_1C0 - OFF_OUT_200);
    total += diff_region("pass[0x1c0] packed_hit", a->buf_out + (OFF_OUT_1C0 - OFF_OUT_START),
                         b->buf_out + (OFF_OUT_1C0 - OFF_OUT_START), OFF_OUT_180 - OFF_OUT_1C0);
    total += diff_region("pass[0x180] irrad_probes", a->buf_out + (OFF_OUT_180 - OFF_OUT_START),
                         b->buf_out + (OFF_OUT_180 - OFF_OUT_START), OFF_OUT_1A0 - OFF_OUT_180);
    total += diff_region("pass[0x1a0] feedback", a->buf_out + (OFF_OUT_1A0 - OFF_OUT_START),
                         b->buf_out + (OFF_OUT_1A0 - OFF_OUT_START), OFF_OUT_160 - OFF_OUT_1A0);
    total += diff_region("pass[0x160] hist_a", a->buf_out + (OFF_OUT_160 - OFF_OUT_START),
                         b->buf_out + (OFF_OUT_160 - OFF_OUT_START), OFF_OUT_1E0 - OFF_OUT_160);
    total += diff_region("pass[0x1e0] hist_b", a->buf_out + (OFF_OUT_1E0 - OFF_OUT_START),
                         b->buf_out + (OFF_OUT_1E0 - OFF_OUT_START), OFF_OUT_END - OFF_OUT_1E0);
    total += diff_region("pass[0x220] img_vc", a->img220, b->img220, c->img_220.size);
    total += diff_region("pass[0x240] img_dist", a->img240, b->img240, c->img_240.size);
    total += diff_region("pass[0x260] img_bin", a->img260, b->img260, c->img_260.size);
    if (a->null_tlas_cnt != b->null_tlas_cnt) {
        fprintf(stderr, "  MISMATCH RQ_NULL_TLAS_COUNTER: base=%u cand=%u\n", a->null_tlas_cnt, b->null_tlas_cnt);
        total++;
    }
    fprintf(stderr, "[%s] %s (%zu differing dwords)\n", label, total == 0 ? "PASS" : "FAIL", total);
    return total;
}

static uint32_t build_chunks(Ctx *c, uint32_t total_rays, const uint32_t *lane_counts, uint32_t num_groups) {
    uint32_t ray_off = 0;
    for (uint32_t g = 0; g < num_groups; g++) {
        uint32_t cnt = lane_counts[g];
        if (cnt == 0 || cnt > 32) { fprintf(stderr, "bad chunk lane count %u\n", cnt); exit(1); }
        // The program subtracts one after extracting this five-bit count.
        // Zero wraps to UINT_MAX, selecting the complete 32-lane wave.
        write_u32(c, OFF_CHUNKS + g * 4, ((cnt & 31u) << 27) | (ray_off & 0x07ffffffu));
        for (uint32_t l = 0; l < cnt; l++) {
            uint32_t id = (ray_off + l) % total_rays;
            uint32_t px = id % IMG_W;
            uint32_t py = (id / IMG_W) % IMG_H;
            write_u32(c, OFF_RAYS + (ray_off + l) * 4, (px & 0xffffu) | (py << 16));
        }
        ray_off += cnt;
    }
    return ray_off;
}

static void print_coverage(Ctx *c, const char *label, const Snapshot *s) {
    uint32_t hits = 0, misses = 0, vis = 0, cont = 0, reg = 0, marked = 0, inst_id = 0, packed = 0;
    uint32_t probes = 0, fb = 0, vc_nz = 0, fp16_zero = 0, fp16_0400 = 0;
    const uint32_t *w200 = (const uint32_t *)(s->buf_out + (OFF_OUT_200 - OFF_OUT_START));
    const uint32_t *w1c0 = (const uint32_t *)(s->buf_out + (OFF_OUT_1C0 - OFF_OUT_START));
    const uint32_t *w180 = (const uint32_t *)(s->buf_out + (OFF_OUT_180 - OFF_OUT_START));
    const uint32_t *w1a0 = (const uint32_t *)(s->buf_out + (OFF_OUT_1A0 - OFF_OUT_START));
    const uint32_t *h1e0 = (const uint32_t *)(s->buf_out + (OFF_OUT_1E0 - OFF_OUT_START));
    const uint32_t *h160 = (const uint32_t *)(s->buf_out + (OFF_OUT_160 - OFF_OUT_START));
    for (uint32_t i = 0; i < 2048; i++) {
        uint32_t w0 = w200[3 * i + 0], w1 = w200[3 * i + 1], w2 = w200[3 * i + 2];
        if (w0 == 0x5a5a5a5au && w1 == 0x5a5a5a5au) continue;
        if (w2 & 0x80000000u) hits++; else misses++;
        if (w2 & 0x10000000u) vis++;
        if (w2 & 0x20000000u) cont++;
        if (w0 & 0x8000u) reg++;
        if ((w0 >> 27) != 31u) marked++;
        if (((w1 >> 10) & 0x7fu) != 0u) inst_id++;
        if ((w0 & 0x7fffu) == 0u) fp16_zero++;
        if ((w0 & 0x7fffu) == 0x400u) fp16_0400++;
        if (w1c0[i] != 0u && w1c0[i] != 0x5a5a5a5au) packed++;
    }
    for (uint32_t i = 0; i < (OFF_OUT_1A0 - OFF_OUT_180) / 4; i++) if (w180[i] == 0x00400040u) probes++;
    for (uint32_t i = 0; i < (OFF_OUT_160 - OFF_OUT_1A0) / 8; i++) if (w1a0[2 * i] != 0x5a5a5a5au) fb++;
    for (uint32_t y = 0; y < 8; y++) {
        const uint32_t *r220 = (const uint32_t *)(s->img220 + y * c->img_220.row_pitch);
        for (uint32_t x = 0; x < IMG_W; x++) if (r220[x] != 0x11223344u && r220[x] != 0u) vc_nz++;
    }
    uint32_t hist_a_tot = 0, hist_b_tot = 0;
    for (uint32_t i = 0; i < 256; i++) { hist_a_tot += h160[i]; hist_b_tot += h1e0[i]; }
    fprintf(stderr, "  cov[%s]: hits=%u misses=%u ss_bin88=%u vis=%u cont=%u reg=%u mark=%u inst_id=%u packed=%u probes=%u fb=%u vc_nz=%u fp16_0=%u fp16_400=%u histA=%u histB=%u\n",
            label, hits, misses, h1e0[88], vis, cont, reg, marked, inst_id, packed, probes / 2, fb, vc_nz, fp16_zero, fp16_0400, hist_a_tot, hist_b_tot);
}

static size_t run_case(Ctx *c, const char *name, uint32_t view, uint32_t s8, uint32_t s9,
                       bool jitter, bool null_tlas, bool alias_trees, uint32_t parts_off,
                       const uint32_t *lane_counts, uint32_t num_groups, bool neg_control) {
    // Configure jitter & TLAS (alias_trees sets far TLAS == near TLAS for 2->3 and 5->6 alias checks)
    write_f32(c, OFF_CB1020 + 0x30u + view * 16, jitter ? (float)(IMG_W * 2u) : (float)IMG_W);
    uint32_t *pd = (uint32_t *)(c->arena + OFF_PASS_DESC);
    uint64_t far_va = null_tlas ? 0ULL : (alias_trees ? c->tlas_near_va : c->tlas_far_va);
    uint64_t near_va = null_tlas ? 0ULL : c->tlas_near_va;
    uint64_t vis_va = null_tlas ? 0ULL : c->tlas_vis_va;
    encode_raw_vsharp(pd + 0x020u / 4, far_va, 256);
    encode_raw_vsharp(pd + 0x080u / 4, near_va, 256);
    encode_raw_vsharp(pd + 0x0e0u / 4, vis_va, 256);

    build_chunks(c, IMG_W * IMG_H, lane_counts, num_groups);

    uint32_t sgpr[64];
    memset(sgpr, 0, sizeof(sgpr));
    sgpr[4] = (uint32_t)(c->arena_va + OFF_GLOBAL_DESC);
    sgpr[5] = (uint32_t)(c->arena_va + OFF_PASS_DESC);
    sgpr[6] = view;
    sgpr[8] = s8;
    sgpr[9] = s9;
    sgpr[10] = (uint32_t)(c->arena_va + OFF_BINDLESS);

    reset_outputs(c, parts_off);
    dispatch_once(c, c->pipe_base, sgpr, num_groups);
    Snapshot sb = take_snapshot(c);

    reset_outputs(c, parts_off);
    dispatch_once(c, c->pipe_cand, sgpr, num_groups);
    Snapshot sc = take_snapshot(c);

    if (neg_control) {
        sc.buf_out[0] ^= 0x01u;
        size_t d = compare_snapshots(c, name, &sb, &sc);
        free_snapshot(&sb); free_snapshot(&sc);
        return (d > 0) ? 0 : 1; // expect d > 0
    }

    size_t diffs = compare_snapshots(c, name, &sb, &sc);
    if (diffs == 0 && !null_tlas && parts_off == 0) print_coverage(c, name, &sb);
    free_snapshot(&sb); free_snapshot(&sc);
    return diffs;
}

static double dispatch_multi(Ctx *c, VkPipeline pipe, const uint32_t sgpr[64], uint32_t groups_x, uint32_t reps) {
    VkCommandBufferBeginInfo cbbi = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO };
    CHECK_VK(vkBeginCommandBuffer(c->cmd, &cbbi));
    // Make the preceding sample's writes visible to this sample's reads.
    VkMemoryBarrier prior = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        .srcAccessMask = VK_ACCESS_SHADER_WRITE_BIT,
        .dstAccessMask = VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT,
    };
    vkCmdPipelineBarrier(c->cmd, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
        VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, 0, 1, &prior, 0, NULL, 0, NULL);
    vkCmdResetQueryPool(c->cmd, c->qpool, 0, 2);
    vkCmdBindPipeline(c->cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pipe);
    vkCmdPushConstants(c->cmd, c->pl, VK_SHADER_STAGE_COMPUTE_BIT, 0, 256, sgpr);
    vkCmdWriteTimestamp(c->cmd, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, c->qpool, 0);
    for (uint32_t r = 0; r < reps; r++) {
        vkCmdDispatch(c->cmd, groups_x, 1, 1);
        if (r + 1 < reps) {
            // Repeated dispatches share outputs, including an image read/modify/write.
            VkMemoryBarrier mb = {
                .sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER,
                .srcAccessMask = VK_ACCESS_SHADER_WRITE_BIT,
                .dstAccessMask = VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT,
            };
            vkCmdPipelineBarrier(c->cmd, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
                VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, 0, 1, &mb, 0, NULL, 0, NULL);
        }
    }
    vkCmdWriteTimestamp(c->cmd, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, c->qpool, 1);
    VkMemoryBarrier host = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        .srcAccessMask = VK_ACCESS_SHADER_WRITE_BIT,
        .dstAccessMask = VK_ACCESS_HOST_READ_BIT | VK_ACCESS_HOST_WRITE_BIT,
    };
    vkCmdPipelineBarrier(c->cmd, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
        VK_PIPELINE_STAGE_HOST_BIT, 0, 1, &host, 0, NULL, 0, NULL);
    CHECK_VK(vkEndCommandBuffer(c->cmd));
    VkSubmitInfo si = { .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &c->cmd };
    CHECK_VK(vkQueueSubmit(c->queue, 1, &si, c->fence));
    CHECK_VK(vkWaitForFences(c->dev, 1, &c->fence, VK_TRUE, UINT64_MAX));
    CHECK_VK(vkResetFences(c->dev, 1, &c->fence));
    uint64_t ts[2] = {0, 0};
    CHECK_VK(vkGetQueryPoolResults(c->dev, c->qpool, 0, 2, sizeof(ts), ts, sizeof(uint64_t),
                                   VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WAIT_BIT));
    return (double)(ts[1] - ts[0]) * (double)c->timestamp_period * 1e-6 / (double)reps; // ms per dispatch
}

static size_t run_bench(Ctx *c, const char *fixture, bool candidate_first) {
    enum { GROUPS = 2048, REPS = 16, ROUNDS = 64, WARM_PAIRS = 32 };
    uint32_t counts[GROUPS];
    for (size_t i = 0; i < GROUPS; i++) counts[i] = 32;
    size_t failures = 0;
    for (uint32_t view = 0; view < 3; view++) {
        char label[128];
        snprintf(label, sizeof(label), "cost-%s-view%u-before", fixture, view);
        failures += run_case(c, label, view, 1, 1, false, false, false, 0,
                             counts, GROUPS, false);
        if (failures) return failures;
        uint8_t *frozen = malloc(OFF_OUT_START);
        if (!frozen) { perror("malloc"); exit(1); }
        memcpy(frozen, c->arena, OFF_OUT_START);

        uint32_t sgpr[64] = {0};
        sgpr[4] = (uint32_t)(c->arena_va + OFF_GLOBAL_DESC);
        sgpr[5] = (uint32_t)(c->arena_va + OFF_PASS_DESC);
        sgpr[6] = view; sgpr[8] = 1; sgpr[9] = 1;
        sgpr[10] = (uint32_t)(c->arena_va + OFF_BINDLESS);
        reset_outputs(c, 0);
        for (size_t w = 0; w < WARM_PAIRS; w++) {
            dispatch_multi(c, candidate_first ? c->pipe_cand : c->pipe_base, sgpr, GROUPS, REPS);
            dispatch_multi(c, candidate_first ? c->pipe_base : c->pipe_cand, sgpr, GROUPS, REPS);
        }
        fprintf(stderr, "COST_CONFIG fixture=%s view=%u first=%s rays=65536 reps=%u rounds=%u warm_pairs=%u serialized=1\n",
                fixture, view, candidate_first ? "candidate" : "stock", REPS, ROUNDS, WARM_PAIRS);
        // Retain every timestamp. Printing happens after each phase so output
        // formatting does not add idle gaps between paired measurements.
        for (size_t phase = 0; phase < 3; phase++) {
            const bool baab = (phase == 1 && candidate_first) || (phase == 2 && !candidate_first);
            const char *order = phase == 0 ? "AA" : (baab ? "BAAB" : "ABBA");
            double samples[ROUNDS][4];
            for (size_t w = 0; w < 8; w++) {
                dispatch_multi(c, c->pipe_base, sgpr, GROUPS, REPS);
                dispatch_multi(c, c->pipe_cand, sgpr, GROUPS, REPS);
            }
            for (size_t round = 0; round < ROUNDS; round++) {
                for (size_t slot = 0; slot < 4; slot++) {
                    bool outer = slot == 0 || slot == 3;
                    bool candidate = phase != 0 && (baab ? outer : !outer);
                    samples[round][slot] = dispatch_multi(c,
                        candidate ? c->pipe_cand : c->pipe_base, sgpr, GROUPS, REPS);
                }
            }
            for (size_t round = 0; round < ROUNDS; round++) {
                for (size_t slot = 0; slot < 4; slot++) {
                    bool outer = slot == 0 || slot == 3;
                    bool candidate = phase != 0 && (baab ? outer : !outer);
                    fprintf(stderr, "COST_SAMPLE,%s,%u,%s,%zu,%zu,%s,%.9f\n", fixture, view,
                            order, round, slot, candidate ? "candidate" : "stock", samples[round][slot]);
                }
            }
        }
        if (memcmp(frozen, c->arena, OFF_OUT_START) != 0) {
            fprintf(stderr, "COST ERROR: input arena changed\n"); failures++;
        }
        free(frozen);
        snprintf(label, sizeof(label), "cost-%s-view%u-after", fixture, view);
        failures += run_case(c, label, view, 1, 1, false, false, false, 0,
                             counts, GROUPS, false);
        if (failures) return failures;
    }
    fprintf(stderr, "COST SUMMARY: all pre/post parity and input-freeze checks passed\n");
    return failures;
}

// V08-UV: reuse the original connected replay. Initialize this fixture once;
// the paired runs below alter only selectors in the SNORM input descriptor.
static bool uv_probe_mode;
static Snapshot uv_dispatch(Ctx *c, VkPipeline pipe, uint32_t view) {
    uint32_t sgpr[64] = {0};
    sgpr[4] = (uint32_t)(c->arena_va + OFF_GLOBAL_DESC);
    sgpr[5] = (uint32_t)(c->arena_va + OFF_PASS_DESC);
    sgpr[6] = view;
    sgpr[8] = 1;
    sgpr[9] = 1;
    sgpr[10] = (uint32_t)(c->arena_va + OFF_BINDLESS);
    reset_outputs(c, 0);
    if (uv_probe_mode) memset(c->arena + 0x600000, 0, 16 + 65536*64);
    dispatch_once(c, pipe, sgpr, 2048);
    return take_snapshot(c);
}

static size_t snapshot_changes(Ctx *c, const Snapshot *a, const Snapshot *b) {
    size_t changed = 0;
    const uint8_t *aa[] = {a->buf_out, a->img220, a->img240, a->img260};
    const uint8_t *bb[] = {b->buf_out, b->img220, b->img240, b->img260};
    const size_t sizes[] = {OFF_OUT_END-OFF_OUT_START, c->img_220.size, c->img_240.size, c->img_260.size};
    for (size_t j = 0; j < 4; j++)
        for (size_t i = 0; i < sizes[j]; i += 4)
            changed += memcmp(aa[j] + i, bb[j] + i, 4) != 0;
    return changed + (a->null_tlas_cnt != b->null_tlas_cnt);
}

static void save_uv_snapshot(Ctx *c, const Snapshot *s, const char *name, uint32_t view) {
    char path[128];
    snprintf(path, sizeof(path), "%s-view%u.bin", name, view);
    FILE *f = fopen(path, "wb");
    if (!f) { perror(path); exit(1); }
    if (fwrite(s->buf_out, 1, OFF_OUT_END-OFF_OUT_START, f) != OFF_OUT_END-OFF_OUT_START ||
        fwrite(s->img220, 1, c->img_220.size, f) != c->img_220.size ||
        fwrite(s->img240, 1, c->img_240.size, f) != c->img_240.size ||
        fwrite(s->img260, 1, c->img_260.size, f) != c->img_260.size ||
        fwrite(&s->null_tlas_cnt, 4, 1, f) != 1 || fclose(f) != 0) {
        fprintf(stderr, "failed to save %s\n", path); exit(1);
    }
}

static size_t run_uv_witness(Ctx *c) {
    const uint32_t selectors[] = {0xfac, 0xfa5, 0xf84, 0xfa0, 0xf88, 0xf81, 0xfb9, 0xfb9, 0xfb9, 0xf89, 0xf89, 0xfbe, 0xfbc, 0xfbc};
    const char *names[] = {"xyzw", "yxzw", "x0zw", "0yzw", "01zw", "10zw", "1w-full", "1w-last", "1w-past", "11-last", "11-past", "zw-full", "xw-full", "xw-past"};
    const uint32_t limits[] = {16384,16384,16384,16384,16384,16384,16384,140,136,140,136,16384,16384,136};
    enum { MODES = sizeof(selectors)/sizeof(selectors[0]) };
    const size_t modes = uv_boundary_mode ? MODES : 6;
    uint32_t counts[2048];
    for (size_t i=0; i<2048; i++) counts[i]=32;
    build_chunks(c, IMG_W*IMG_H, counts, 2048);
    // The original checkerboard-alpha material selects float UVs. Select the
    // existing SNORM allocation once, before freezing all input bytes.
    write_u32(c, OFF_MATERIALS + 4*0x74u + 16, 5);
    const size_t descriptor_word = OFF_BINDLESS + 5*32 + 12;
    uint32_t *word = (uint32_t *)(c->arena + descriptor_word);
    const uint32_t original = *word;
    uint8_t *frozen = malloc(OFF_OUT_START);
    memcpy(frozen, c->arena, OFF_OUT_START);
    size_t failures = 0;
    for (uint32_t view=0; view<3; view++) {
        Snapshot stocks[MODES];
        for (size_t m=0; m<modes; m++) {
            word[-1] = limits[m];
            *word = (original & ~0xfffu) | selectors[m];
            stocks[m] = uv_dispatch(c, c->pipe_base, view);
            if (uv_probe_mode) {
                uint32_t count; memcpy(&count, c->arena + 0x600000, 4);
                fprintf(stderr, "PROBE %s view%u records=%u\n", names[m], view, count);
                if (count > 65536) { fprintf(stderr, "probe ring overflow\n"); exit(1); }
                char path[128]; snprintf(path, sizeof(path), "probe-%s-view%u.bin", names[m], view);
                FILE *f = fopen(path, "wb");
                size_t bytes = 16 + (size_t)count*64;
                if (!f || fwrite(c->arena + 0x600000, 1, bytes, f) != bytes || fclose(f) != 0) {
                    fprintf(stderr, "probe save failed\n"); exit(1);
                }
            }
            if (memcmp(frozen, c->arena, descriptor_word-4) != 0 ||
                memcmp(frozen+descriptor_word+4, c->arena+descriptor_word+4,
                       OFF_OUT_START-descriptor_word-4) != 0 ||
                ((*word ^ original) & ~0xfffu) != 0 || word[-1] != limits[m]) {
                fprintf(stderr, "input freeze failed at %s view%u\n", names[m], view); exit(1);
            }
            char label[96];
            snprintf(label, sizeof(label), "stock-%s", names[m]);
            save_uv_snapshot(c, &stocks[m], label, view);
            fprintf(stderr, "STOCK INPUT %s view%u word3=0x%08x changed_dwords_vs_identity=%zu; input bytes fixed\n",
                    names[m], view, *word, m ? snapshot_changes(c, &stocks[0], &stocks[m]) : 0);
        }
        // Run A/A first, then candidate. Stock observations are complete for
        // every selector before any candidate dispatch in this view.
        word[-1] = 16384;
        *word = original;
        Snapshot repeat = uv_dispatch(c, c->pipe_base, view);
        failures += compare_snapshots(c, "stock-identity-repeat", &stocks[0], &repeat);
        free_snapshot(&repeat);
        for (size_t m=0; m<modes; m++) {
            word[-1] = limits[m];
            *word = (original & ~0xfffu) | selectors[m];
            Snapshot cand = uv_dispatch(c, c->pipe_cand, view);
            char label[96];
            snprintf(label, sizeof(label), "candidate-%s", names[m]);
            save_uv_snapshot(c, &cand, label, view);
            snprintf(label, sizeof(label), "uv-%s-view%u", names[m], view);
            failures += compare_snapshots(c, label, &stocks[m], &cand);
            free_snapshot(&cand);
            free_snapshot(&stocks[m]);
        }
    }
    word[-1] = 16384;
    *word = original;
    free(frozen);
    fprintf(stderr, "V08-UV SUMMARY: %s (%zu differing dwords)\n", failures ? "FAILED" : "PASSED", failures);
    return failures;
}

// Check complete production programs using distinct pixels, so active lanes
// never race on pixel outputs. Histogram counters start at nonzero values.
static void reset_histogram_outputs(Ctx *c) {
    reset_outputs(c, 0);
    for (uint32_t i = 0; i < 16384; i++) {
        write_u32(c, OFF_OUT_160 + 4*i, 1000+i);
        write_u32(c, OFF_OUT_1E0 + 4*i, 1100+i);
    }
}

static size_t check_histogram_counts(const Snapshot *s, uint32_t site,
                                    uint32_t leader, uint32_t count, uint32_t flags) {
    const uint32_t offsets[] = {OFF_OUT_160, OFF_OUT_1E0}, keys[] = {2, 77};
    size_t failures = 0;
    for (uint32_t h = 0; h < 2; h++) {
        const uint32_t *words = (const uint32_t *)(s->buf_out + offsets[h] - OFF_OUT_START);
        uint32_t selected = keys[h] + (((flags >> h) & 1u) ? leader : 0);
        for (uint32_t i = 0; i < 16384; i++) {
            uint32_t want = 1000 + 100*h + i + ((h == site && i == selected) ? count : 0);
            if (words[i] != want) {
                if (failures < 4) fprintf(stderr,
                    "HISTOGRAM EXPECTATION FAILED site=%u leader=%u count=%u flags=%u histogram=%u bin=%u got=%u expected=%u\n",
                    site, leader, count, flags, h, i, words[i], want);
                failures++;
            }
        }
    }
    return failures;
}

static size_t run_histogram_leaders(Ctx *c) {
    uint32_t counts[2048];
    for (size_t i = 0; i < 2048; i++) counts[i] = 32;
    build_chunks(c, IMG_W * IMG_H, counts, 2048);
    Snapshot discovery = uv_dispatch(c, c->pipe_base, 0);
    const uint32_t keys[] = {0x8002, 77};
    uint32_t pixels[2][32], found[2] = {0, 0};
    // Reserve the final row for a distinct invalid ray in each inactive lane.
    for (uint32_t y = 0; y < IMG_H-1; y++) {
        const uint32_t *row = (const uint32_t *)(discovery.img260 + y*c->img_260.row_pitch);
        for (uint32_t x = 0; x < IMG_W; x++)
            for (uint32_t site = 0; site < 2; site++)
                if (row[x] == keys[site] && found[site] < 32)
                    pixels[site][found[site]++] = x | (y << 16);
    }
    free_snapshot(&discovery);
    if (found[0] != 32 || found[1] != 32) {
        fprintf(stderr, "histogram stock discovery incomplete: %u/%u pixels\n", found[0], found[1]);
        return 1;
    }
    for (uint32_t site = 0; site < 2; site++) {
        fprintf(stderr, "HISTOGRAM STOCK PIXELS site=%u key=%u:", site, keys[site]);
        for (uint32_t i = 0; i < 32; i++) fprintf(stderr, " %08x", pixels[site][i]);
        fprintf(stderr, "\n");
    }
    uint32_t *invalid = (uint32_t *)((uint8_t *)c->img_280.mapped + (IMG_H-1)*c->img_280.row_pitch);
    for (uint32_t i = 0; i < 32; i++) invalid[i] = 0;
    uint32_t sgpr[64] = {0};
    sgpr[4] = (uint32_t)(c->arena_va + OFF_GLOBAL_DESC);
    sgpr[5] = (uint32_t)(c->arena_va + OFF_PASS_DESC);
    sgpr[8] = 1; sgpr[9] = 1;
    sgpr[10] = (uint32_t)(c->arena_va + OFF_BINDLESS);
    uint32_t *pd = (uint32_t *)(c->arena + OFF_PASS_DESC);
    uint8_t *frozen = malloc(OFF_OUT_START);
    if (!frozen) { perror("malloc"); exit(1); }
    size_t cases = 0, failures = 0;
    for (uint32_t site = 0; site < 2; site++)
        for (uint32_t flags = 0; flags < 4; flags++)
            for (uint32_t leader = 0; leader < 32; leader++)
                for (uint32_t arm = 0; arm < (leader == 31 ? 1u : 2u); arm++) {
                    uint32_t count = arm ? 32-leader : 1;
                    pd[0x160/4+3] = (pd[0x160/4+3] & ~(1u<<23)) | ((flags & 1u)<<23);
                    pd[0x1e0/4+3] = (pd[0x1e0/4+3] & ~(1u<<23)) | (((flags>>1)&1u)<<23);
                    write_u32(c, OFF_CHUNKS, 0);
                    for (uint32_t lane = 0; lane < 32; lane++) {
                        uint32_t pixel = (lane >= leader && lane < leader+count)
                            ? pixels[site][lane-leader] : lane | ((IMG_H-1)<<16);
                        write_u32(c, OFF_RAYS + 4*lane, pixel);
                    }
                    memcpy(frozen, c->arena, OFF_OUT_START);
                    reset_histogram_outputs(c);
                    dispatch_once(c, c->pipe_base, sgpr, 1);
                    Snapshot stock = take_snapshot(c);
                    failures += check_histogram_counts(&stock, site, leader, count, flags);
                    if (memcmp(frozen, c->arena, OFF_OUT_START)) failures++;
                    reset_histogram_outputs(c);
                    dispatch_once(c, c->pipe_cand, sgpr, 1);
                    Snapshot candidate = take_snapshot(c);
                    failures += check_histogram_counts(&candidate, site, leader, count, flags);
                    if (memcmp(frozen, c->arena, OFF_OUT_START)) failures++;
                    char label[128];
                    snprintf(label, sizeof(label), "histogram-site%u-flags%u-leader%u-count%u", site, flags, leader, count);
                    failures += compare_snapshots(c, label, &stock, &candidate);
                    free_snapshot(&stock); free_snapshot(&candidate);
                    cases++;
                }
    free(frozen);
    fprintf(stderr, "HISTOGRAM SUMMARY: %s cases=%zu expected=504 failures=%zu; full outputs and input arena checked\n",
            !failures && cases == 504 ? "PASSED" : "FAILED", cases, failures);
    return failures + (cases != 504);
}

int main(int argc, char **argv) {
    if (argc < 3) {
        fprintf(stderr, "usage: %s <base.spv> <cand.spv> [--parity] [--bench]\n", argv[0]);
        return 2;
    }
    bool do_parity = true, do_bench = false, candidate_first = false;
    bool cost_original = argc > 3 && strcmp(argv[3], "--cost-original") == 0;
    bool cost_snorm = argc > 3 && strcmp(argv[3], "--cost-snorm") == 0;
    bool cost_asymmetric = argc > 3 && strcmp(argv[3], "--cost-asymmetric") == 0;
    for (int i = 3; i < argc; i++) {
        if (strcmp(argv[i], "--candidate-first") == 0) candidate_first = true;
        if (strcmp(argv[i], "--bench") == 0) do_bench = true;
        if (strcmp(argv[i], "--bench-only") == 0) { do_parity = false; do_bench = true; }
    }

    uv_boundary_mode = argc > 3 && strcmp(argv[3], "--uv-boundaries") == 0;
    uv_asymmetric_mode = cost_asymmetric || uv_boundary_mode || (argc > 3 && strcmp(argv[3], "--uv-asymmetric") == 0);
    Ctx c;
    init_vulkan(&c, argv[1], argv[2]);
    setup_static_tables(&c);
    populate_input_images(&c);
    if (argc > 3 && strcmp(argv[3], "--histogram-leaders") == 0) return run_histogram_leaders(&c) ? 1 : 0;

    if (cost_original || cost_snorm || cost_asymmetric) {
        if (!cost_original) write_u32(&c, OFF_MATERIALS + 4*0x74u + 16, 5);
        if (cost_asymmetric) {
            uint32_t *word = (uint32_t *)(c.arena + OFF_BINDLESS + 5*32 + 12);
            *word = (*word & ~0xfffu) | 0xfa5u;
        }
        const char *fixture = cost_original ? "original-float" :
                              (cost_asymmetric ? "asymmetric-snorm-yx" : "snorm-xy");
        return run_bench(&c, fixture, candidate_first) ? 1 : 0;
    }
    uv_probe_mode = argc > 4 && strcmp(argv[4], "--probe") == 0;
    if (uv_asymmetric_mode || (argc > 3 && strcmp(argv[3], "--uv-witness") == 0)) return run_uv_witness(&c) ? 1 : 0;

    size_t total_fail = 0;
    if (do_parity) {
        uint32_t partial[8] = { 1, 2, 7, 15, 16, 31, 32, 32 };
        uint32_t full64[64];
        for (int i = 0; i < 64; i++) full64[i] = 32;

        total_fail += run_case(&c, "view0_s8=1_s9=1_full",       0, 1, 1, false, false, false, 0, full64, 64, false);
        total_fail += run_case(&c, "view0_s8=0_s9=1_jitter",     0, 0, 1, true,  false, false, 0, full64, 64, false);
        total_fail += run_case(&c, "view0_s8=1_s9=0_partial",    0, 1, 0, false, false, false, 0, partial, 8, false);
        total_fail += run_case(&c, "view0_5to6_aliased_trees",   0, 1, 1, false, false, true,  0, full64, 64, false);
        total_fail += run_case(&c, "view1_s8=1_s9=1_full",       1, 1, 1, false, false, false, 0, full64, 64, false);
        total_fail += run_case(&c, "view1_s8=1_s9=1_jitter",     1, 1, 1, true,  false, false, 0, partial, 8, false);
        total_fail += run_case(&c, "view2_s8=1_s9=1_full",       2, 1, 1, false, false, false, 0, full64, 64, false);
        total_fail += run_case(&c, "view2_2to3_aliased_trees",   2, 1, 1, false, false, true,  0, full64, 64, false);
        total_fail += run_case(&c, "view2_s8=0_s9=0_partial",    2, 0, 0, false, false, false, 0, partial, 8, false);
        total_fail += run_case(&c, "null_tlas_counter",          0, 1, 1, false, true,  false, 0, partial, 8, false);
        total_fail += run_case(&c, "parts_off_reflections",      0, 1, 1, false, false, false, 1, partial, 8, false);
        total_fail += run_case(&c, "negative_control_catch",     0, 1, 1, false, false, false, 0, partial, 4, true);

        fprintf(stderr, "PARITY SUMMARY: %s (total_fail=%zu)\n", total_fail == 0 ? "ALL PASSED" : "FAILED", total_fail);
    }

    if (do_bench && total_fail == 0) {
        total_fail += run_bench(&c, "original-float", candidate_first);
    }
    return total_fail == 0 ? 0 : 1;
}
