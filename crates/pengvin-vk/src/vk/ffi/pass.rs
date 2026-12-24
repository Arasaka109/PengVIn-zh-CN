use super::VkCommandBuffer;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct Units(pub u16);

impl Units {
    pub const NONE: Self = Self(0);
    pub const FRONT: Self = Self(0x001);
    pub const GEOMETRY: Self = Self(0x002);
    pub const DEPTH: Self = Self(0x004);
    pub const PIXEL: Self = Self(0x008);
    pub const COLOR: Self = Self(0x010);
    pub const COMPUTE: Self = Self(0x020);
    pub const COPY: Self = Self(0x040);
    pub const BUILD: Self = Self(0x080);
    pub const HOST: Self = Self(0x100);
    pub const DRAWS: Self = Self(0x01f);
    pub const ALL: Self = Self(0x1ff);

    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn meets(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct Stale(pub u32);

impl Stale {
    pub const NONE: Self = Self(0);
    pub const TEXTURE: Self = Self(0x1);
    pub const DATA: Self = Self(0x2);
    pub const CONSTANT: Self = Self(0x4);
    pub const INDIRECT: Self = Self(0x8);
    pub const HEADERS: Self = Self(0x10);

    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct VkPassWaitPENGVIN {
    pub pass: u32,
    pub from: Units,
    pub to: Units,
    pub stale: Stale,
}

#[derive(Clone, Copy, Debug)]
#[repr(C)]
#[allow(non_snake_case)]
pub struct VkPassBeginPENGVIN {
    pub pass: u32,
    pub units: u32,
    pub waitCount: u32,
    pub chained: u32,
    pub pWaits: *const VkPassWaitPENGVIN,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct VkPassEndPENGVIN {
    pub pass: u32,
    pub made: Units,
    pub later: Units,
    pub queues: u32,
}

const _: () = assert!(size_of::<VkPassWaitPENGVIN>() == 12);
const _: () = assert!(size_of::<VkPassBeginPENGVIN>() == 24);
const _: () = assert!(size_of::<VkPassEndPENGVIN>() == 12);

pub type PFN_vkCmdBeginPassPENGVIN = unsafe extern "system" fn(VkCommandBuffer, *const VkPassBeginPENGVIN);
pub type PFN_vkCmdEndPassPENGVIN = unsafe extern "system" fn(VkCommandBuffer, *const VkPassEndPENGVIN);
