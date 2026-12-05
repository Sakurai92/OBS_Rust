use ash::vk;
use ash::vk::Handle;
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr};
use std::sync::Mutex;

// ---------------------------------------------------------------- loader ABI (vk_layer.h)
const LOADER_INSTANCE_CREATE_INFO: i32 = 47;
const LOADER_DEVICE_CREATE_INFO: i32 = 48;
const LAYER_LINK_INFO: i32 = 0;
const LOADER_DATA_CALLBACK: i32 = 1;

#[repr(C)]
struct LayerInstanceLink {
    next: *mut LayerInstanceLink,
    gipa: vk::PFN_vkGetInstanceProcAddr,
    gpdpa: *const c_void,
}
#[repr(C)]
struct LayerInstanceCreateInfo {
    s_type: i32,
    p_next: *const c_void,
    function: i32,
    u: *mut c_void,
}
#[repr(C)]
struct LayerDeviceLink {
    next: *mut LayerDeviceLink,
    gipa: vk::PFN_vkGetInstanceProcAddr,
    gdpa: vk::PFN_vkGetDeviceProcAddr,
}
type SetDeviceLoaderData = unsafe extern "system" fn(vk::Device, *mut c_void) -> vk::Result;

#[repr(C)]
pub struct NegotiateLayerInterface {
    s_type: i32,
    p_next: *mut c_void,
    loader_layer_interface_version: u32,
    gipa: Option<vk::PFN_vkGetInstanceProcAddr>,
    gdpa: Option<vk::PFN_vkGetDeviceProcAddr>,
    gpdpa: *const c_void,
}

unsafe fn key<T: Handle>(h: T) -> usize {
    let p = h.as_raw() as usize as *const usize;
    if p.is_null() {
        0
    } else {
        *p
    }
}

// ---------------------------------------------------------------- state
struct Inst {
    gipa: vk::PFN_vkGetInstanceProcAddr,
    destroy: vk::PFN_vkDestroyInstance,
    mem_props: vk::PFN_vkGetPhysicalDeviceMemoryProperties,
    handle: vk::Instance,
}

macro_rules! dev_fns {
    ($($f:ident : $t:ty = $n:literal),* $(,)?) => {
        #[allow(non_snake_case)]
        struct Fns { $($f: $t),* }
        impl Fns {
            unsafe fn load(gdpa: vk::PFN_vkGetDeviceProcAddr, d: vk::Device) -> Option<Fns> {
                Some(Fns { $($f: std::mem::transmute::<unsafe extern "system" fn(), $t>(gdpa(d, concat!($n, "\0").as_ptr() as *const c_char)?)),* })
            }
        }
    };
}

dev_fns! {
    destroy_device: vk::PFN_vkDestroyDevice = "vkDestroyDevice",
    create_swapchain: vk::PFN_vkCreateSwapchainKHR = "vkCreateSwapchainKHR",
    destroy_swapchain: vk::PFN_vkDestroySwapchainKHR = "vkDestroySwapchainKHR",
    get_swapchain_images: vk::PFN_vkGetSwapchainImagesKHR = "vkGetSwapchainImagesKHR",
    queue_present: vk::PFN_vkQueuePresentKHR = "vkQueuePresentKHR",
    get_queue: vk::PFN_vkGetDeviceQueue = "vkGetDeviceQueue",
    create_pool: vk::PFN_vkCreateCommandPool = "vkCreateCommandPool",
    destroy_pool: vk::PFN_vkDestroyCommandPool = "vkDestroyCommandPool",
    alloc_cmd: vk::PFN_vkAllocateCommandBuffers = "vkAllocateCommandBuffers",
    begin_cmd: vk::PFN_vkBeginCommandBuffer = "vkBeginCommandBuffer",
    end_cmd: vk::PFN_vkEndCommandBuffer = "vkEndCommandBuffer",
    reset_cmd: vk::PFN_vkResetCommandBuffer = "vkResetCommandBuffer",
    barrier: vk::PFN_vkCmdPipelineBarrier = "vkCmdPipelineBarrier",
    copy: vk::PFN_vkCmdCopyImageToBuffer = "vkCmdCopyImageToBuffer",
    submit: vk::PFN_vkQueueSubmit = "vkQueueSubmit",
    create_buffer: vk::PFN_vkCreateBuffer = "vkCreateBuffer",
    destroy_buffer: vk::PFN_vkDestroyBuffer = "vkDestroyBuffer",
    buf_reqs: vk::PFN_vkGetBufferMemoryRequirements = "vkGetBufferMemoryRequirements",
    alloc_mem: vk::PFN_vkAllocateMemory = "vkAllocateMemory",
    free_mem: vk::PFN_vkFreeMemory = "vkFreeMemory",
    bind_buf: vk::PFN_vkBindBufferMemory = "vkBindBufferMemory",
    map_mem: vk::PFN_vkMapMemory = "vkMapMemory",
    create_fence: vk::PFN_vkCreateFence = "vkCreateFence",
    destroy_fence: vk::PFN_vkDestroyFence = "vkDestroyFence",
    wait_fences: vk::PFN_vkWaitForFences = "vkWaitForFences",
    reset_fences: vk::PFN_vkResetFences = "vkResetFences",
    create_sem: vk::PFN_vkCreateSemaphore = "vkCreateSemaphore",
    destroy_sem: vk::PFN_vkDestroySemaphore = "vkDestroySemaphore",
    wait_idle: vk::PFN_vkDeviceWaitIdle = "vkDeviceWaitIdle",
}

struct Dev {
    handle: vk::Device,
    gdpa: vk::PFN_vkGetDeviceProcAddr,
    set_loader_data: Option<SetDeviceLoaderData>,
    mem: vk::PhysicalDeviceMemoryProperties,
    f: Fns,
    queues: HashMap<u64, u32>,
    pools: HashMap<u32, vk::CommandPool>,
}

struct Copy {
    cmd: vk::CommandBuffer,
    family: u32,
    fence: vk::Fence,
    sem: vk::Semaphore,
    buf: vk::Buffer,
    mem: vk::DeviceMemory,
    ptr: *const u8,
}

struct Swap {
    dev_key: usize,
    images: Vec<vk::Image>,
    extent: vk::Extent2D,
    format: vk::Format,
    copy: Option<Copy>,
}

struct State {
    inst: HashMap<usize, Inst>,
    dev: HashMap<usize, Dev>,
    swap: HashMap<u64, Swap>,
}
unsafe impl Send for State {}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(|| State { inst: HashMap::new(), dev: HashMap::new(), swap: HashMap::new() }))
}

fn name_eq(p: *const c_char, s: &str) -> bool {
    !p.is_null() && unsafe { CStr::from_ptr(p) }.to_bytes() == s.as_bytes()
}

// ---------------------------------------------------------------- entry points
#[no_mangle]
pub unsafe extern "system" fn OBSR_NegotiateLoaderLayerInterfaceVersion(v: *mut NegotiateLayerInterface) -> vk::Result {
    if v.is_null() {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    }
    let v = &mut *v;
    if v.loader_layer_interface_version > 2 {
        v.loader_layer_interface_version = 2;
    }
    v.gipa = Some(OBSR_GetInstanceProcAddr);
    v.gdpa = Some(OBSR_GetDeviceProcAddr);
    v.gpdpa = std::ptr::null();
    vk::Result::SUCCESS
}

fn ours_instance(name: *const c_char) -> vk::PFN_vkVoidFunction {
    unsafe {
        Some(if name_eq(name, "vkGetInstanceProcAddr") {
            std::mem::transmute::<vk::PFN_vkGetInstanceProcAddr, unsafe extern "system" fn()>(OBSR_GetInstanceProcAddr)
        } else if name_eq(name, "vkCreateInstance") {
            std::mem::transmute::<vk::PFN_vkCreateInstance, unsafe extern "system" fn()>(create_instance)
        } else if name_eq(name, "vkDestroyInstance") {
            std::mem::transmute::<vk::PFN_vkDestroyInstance, unsafe extern "system" fn()>(destroy_instance)
        } else if name_eq(name, "vkCreateDevice") {
            std::mem::transmute::<vk::PFN_vkCreateDevice, unsafe extern "system" fn()>(create_device)
        } else {
            return ours_device(name);
        })
    }
}

fn ours_device(name: *const c_char) -> vk::PFN_vkVoidFunction {
    unsafe {
        Some(if name_eq(name, "vkGetDeviceProcAddr") {
            std::mem::transmute::<vk::PFN_vkGetDeviceProcAddr, unsafe extern "system" fn()>(OBSR_GetDeviceProcAddr)
        } else if name_eq(name, "vkDestroyDevice") {
            std::mem::transmute::<vk::PFN_vkDestroyDevice, unsafe extern "system" fn()>(destroy_device)
        } else if name_eq(name, "vkCreateSwapchainKHR") {
            std::mem::transmute::<vk::PFN_vkCreateSwapchainKHR, unsafe extern "system" fn()>(create_swapchain)
        } else if name_eq(name, "vkDestroySwapchainKHR") {
            std::mem::transmute::<vk::PFN_vkDestroySwapchainKHR, unsafe extern "system" fn()>(destroy_swapchain)
        } else if name_eq(name, "vkQueuePresentKHR") {
            std::mem::transmute::<vk::PFN_vkQueuePresentKHR, unsafe extern "system" fn()>(queue_present)
        } else if name_eq(name, "vkGetDeviceQueue") {
            std::mem::transmute::<vk::PFN_vkGetDeviceQueue, unsafe extern "system" fn()>(get_device_queue)
        } else {
            return None;
        })
    }
}

#[no_mangle]
pub unsafe extern "system" fn OBSR_GetInstanceProcAddr(instance: vk::Instance, name: *const c_char) -> vk::PFN_vkVoidFunction {
    if let Some(f) = ours_instance(name) {
        return Some(f);
    }
    if instance == vk::Instance::null() {
        return None;
    }
    let k = key(instance);
    let next = with(|s| s.inst.get(&k).map(|i| i.gipa));
    next.and_then(|g| g(instance, name))
}

#[no_mangle]
pub unsafe extern "system" fn OBSR_GetDeviceProcAddr(device: vk::Device, name: *const c_char) -> vk::PFN_vkVoidFunction {
    if let Some(f) = ours_device(name) {
        return Some(f);
    }
    let k = key(device);
    let next = with(|s| s.dev.get(&k).map(|d| d.gdpa));
    next.and_then(|g| g(device, name))
}

unsafe fn find_chain(mut p: *const c_void, s_type: i32, function: i32) -> *mut LayerInstanceCreateInfo {
    while !p.is_null() {
        let c = p as *mut LayerInstanceCreateInfo;
        if (*c).s_type == s_type && (*c).function == function {
            return c;
        }
        p = (*c).p_next;
    }
    std::ptr::null_mut()
}

unsafe extern "system" fn create_instance(
    ci: *const vk::InstanceCreateInfo<'_>,
    alloc: *const vk::AllocationCallbacks<'_>,
    out: *mut vk::Instance,
) -> vk::Result {
    let chain = find_chain((*ci).p_next, LOADER_INSTANCE_CREATE_INFO, LAYER_LINK_INFO);
    if chain.is_null() {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    }
    let link = (*chain).u as *mut LayerInstanceLink;
    let gipa = (*link).gipa;
    (*chain).u = (*link).next as *mut c_void;
    let Some(create) = gipa(vk::Instance::null(), c"vkCreateInstance".as_ptr()) else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };
    let create: vk::PFN_vkCreateInstance = std::mem::transmute(create);
    let r = create(ci, alloc, out);
    if r != vk::Result::SUCCESS {
        return r;
    }
    let inst = *out;
    let get = |n: &CStr| gipa(inst, n.as_ptr());
    if let (Some(d), Some(m)) = (get(c"vkDestroyInstance"), get(c"vkGetPhysicalDeviceMemoryProperties")) {
        let i = Inst { gipa, destroy: std::mem::transmute(d), mem_props: std::mem::transmute(m), handle: inst };
        with(|s| s.inst.insert(key(inst), i));
    }
    r
}

unsafe extern "system" fn destroy_instance(instance: vk::Instance, alloc: *const vk::AllocationCallbacks<'_>) {
    let i = with(|s| s.inst.remove(&key(instance)));
    if let Some(i) = i {
        (i.destroy)(instance, alloc);
    }
}

unsafe extern "system" fn create_device(
    phys: vk::PhysicalDevice,
    ci: *const vk::DeviceCreateInfo<'_>,
    alloc: *const vk::AllocationCallbacks<'_>,
    out: *mut vk::Device,
) -> vk::Result {
    let chain = find_chain((*ci).p_next, LOADER_DEVICE_CREATE_INFO, LAYER_LINK_INFO);
    if chain.is_null() {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    }
    let link = (*chain).u as *mut LayerDeviceLink;
    let (gipa, gdpa) = ((*link).gipa, (*link).gdpa);
    (*chain).u = (*link).next as *mut c_void;
    let cb = find_chain((*ci).p_next, LOADER_DEVICE_CREATE_INFO, LOADER_DATA_CALLBACK);
    let set_loader_data: Option<SetDeviceLoaderData> =
        if cb.is_null() { None } else { Some(std::mem::transmute::<*mut c_void, SetDeviceLoaderData>((*cb).u)) };
    // the instance of this physical device (same dispatch key)
    let inst = with(|s| s.inst.get(&key(phys)).map(|i| (i.handle, i.mem_props)));
    let Some((instance, mem_props)) = inst else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };
    let Some(create) = gipa(instance, c"vkCreateDevice".as_ptr()) else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };
    let create: vk::PFN_vkCreateDevice = std::mem::transmute(create);
    let r = create(phys, ci, alloc, out);
    if r != vk::Result::SUCCESS {
        return r;
    }
    let dev = *out;
    let mut mem = vk::PhysicalDeviceMemoryProperties::default();
    mem_props(phys, &mut mem);
    if let Some(f) = Fns::load(gdpa, dev) {
        let d = Dev { handle: dev, gdpa, set_loader_data, mem, f, queues: HashMap::new(), pools: HashMap::new() };
        with(|s| s.dev.insert(key(dev), d));
    }
    r
}

unsafe extern "system" fn destroy_device(device: vk::Device, alloc: *const vk::AllocationCallbacks<'_>) {
    let k = key(device);
    let (d, swaps) = with(|s| {
        let sw: Vec<u64> = s.swap.iter().filter(|(_, v)| v.dev_key == k).map(|(h, _)| *h).collect();
        let swaps: Vec<Swap> = sw.iter().filter_map(|h| s.swap.remove(h)).collect();
        (s.dev.remove(&k), swaps)
    });
    if let Some(d) = d {
        let _ = (d.f.wait_idle)(device);
        for mut sw in swaps {
            free_copy(&d, sw.copy.take());
        }
        for (_, p) in d.pools {
            (d.f.destroy_pool)(device, p, std::ptr::null());
        }
        (d.f.destroy_device)(device, alloc);
    }
}

unsafe extern "system" fn get_device_queue(device: vk::Device, family: u32, index: u32, out: *mut vk::Queue) {
    let k = key(device);
    let f = with(|s| s.dev.get(&k).map(|d| d.f.get_queue));
    if let Some(f) = f {
        f(device, family, index, out);
        let q = (*out).as_raw();
        with(|s| {
            if let Some(d) = s.dev.get_mut(&k) {
                d.queues.insert(q, family);
            }
        });
    }
}

unsafe extern "system" fn create_swapchain(
    device: vk::Device,
    ci: *const vk::SwapchainCreateInfoKHR<'_>,
    alloc: *const vk::AllocationCallbacks<'_>,
    out: *mut vk::SwapchainKHR,
) -> vk::Result {
    let k = key(device);
    let Some(f) = with(|s| s.dev.get(&k).map(|d| (d.f.create_swapchain, d.f.get_swapchain_images))) else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };
    // the copy needs TRANSFER_SRC on the images (OBS adds it the same way)
    let mut info = *ci;
    info.image_usage |= vk::ImageUsageFlags::TRANSFER_SRC;
    let mut r = (f.0)(device, &info, alloc, out);
    if r != vk::Result::SUCCESS {
        r = (f.0)(device, ci, alloc, out);
        if r != vk::Result::SUCCESS {
            return r;
        }
        return r; // created without TRANSFER_SRC: not capturable
    }
    let mut n = 0u32;
    let _ = (f.1)(device, *out, &mut n, std::ptr::null_mut());
    let mut images = vec![vk::Image::null(); n as usize];
    let _ = (f.1)(device, *out, &mut n, images.as_mut_ptr());
    images.truncate(n as usize);
    let sw = Swap { dev_key: k, images, extent: info.image_extent, format: info.image_format, copy: None };
    with(|s| s.swap.insert((*out).as_raw(), sw));
    r
}

unsafe fn free_copy(d: &Dev, c: Option<Copy>) {
    if let Some(c) = c {
        let dev = d.handle;
        (d.f.destroy_fence)(dev, c.fence, std::ptr::null());
        (d.f.destroy_sem)(dev, c.sem, std::ptr::null());
        (d.f.destroy_buffer)(dev, c.buf, std::ptr::null());
        (d.f.free_mem)(dev, c.mem, std::ptr::null());
    }
}

unsafe extern "system" fn destroy_swapchain(
    device: vk::Device,
    sc: vk::SwapchainKHR,
    alloc: *const vk::AllocationCallbacks<'_>,
) {
    let k = key(device);
    with(|s| {
        let sw = s.swap.remove(&sc.as_raw());
        if let Some(d) = s.dev.get(&k) {
            if let Some(mut sw) = sw {
                if sw.copy.is_some() {
                    let _ = (d.f.wait_idle)(device);
                }
                free_copy(d, sw.copy.take());
            }
            (d.f.destroy_swapchain)(device, sc, alloc);
        }
    });
}

unsafe fn make_copy(d: &mut Dev, family: u32, size: u64) -> Option<Copy> {
    let dev = d.handle;
    let pool = match d.pools.get(&family) {
        Some(p) => *p,
        None => {
            let ci = vk::CommandPoolCreateInfo::default()
                .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER)
                .queue_family_index(family);
            let mut p = vk::CommandPool::null();
            if (d.f.create_pool)(dev, &ci, std::ptr::null(), &mut p) != vk::Result::SUCCESS {
                return None;
            }
            d.pools.insert(family, p);
            p
        }
    };
    let ai = vk::CommandBufferAllocateInfo::default()
        .command_pool(pool)
        .level(vk::CommandBufferLevel::PRIMARY)
        .command_buffer_count(1);
    let mut cmd = vk::CommandBuffer::null();
    if (d.f.alloc_cmd)(dev, &ai, &mut cmd) != vk::Result::SUCCESS {
        return None;
    }
    // dispatchable object created below the loader: give it the loader's dispatch
    if let Some(set) = d.set_loader_data {
        let _ = set(dev, cmd.as_raw() as usize as *mut c_void);
    } else {
        *(cmd.as_raw() as usize as *mut usize) = *(dev.as_raw() as usize as *const usize);
    }
    let bi = vk::BufferCreateInfo::default()
        .size(size)
        .usage(vk::BufferUsageFlags::TRANSFER_DST)
        .sharing_mode(vk::SharingMode::EXCLUSIVE);
    let mut buf = vk::Buffer::null();
    if (d.f.create_buffer)(dev, &bi, std::ptr::null(), &mut buf) != vk::Result::SUCCESS {
        return None;
    }
    let mut req = vk::MemoryRequirements::default();
    (d.f.buf_reqs)(dev, buf, &mut req);
    let want = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
    let pick = |extra: vk::MemoryPropertyFlags| {
        (0..d.mem.memory_type_count).find(|&i| {
            req.memory_type_bits & (1 << i) != 0
                && d.mem.memory_types[i as usize].property_flags.contains(want | extra)
        })
    };
    let Some(ty) = pick(vk::MemoryPropertyFlags::HOST_CACHED).or_else(|| pick(vk::MemoryPropertyFlags::empty())) else {
        (d.f.destroy_buffer)(dev, buf, std::ptr::null());
        return None;
    };
    let mi = vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(ty);
    let mut mem = vk::DeviceMemory::null();
    if (d.f.alloc_mem)(dev, &mi, std::ptr::null(), &mut mem) != vk::Result::SUCCESS {
        (d.f.destroy_buffer)(dev, buf, std::ptr::null());
        return None;
    }
    let _ = (d.f.bind_buf)(dev, buf, mem, 0);
    let mut ptr = std::ptr::null_mut();
    let _ = (d.f.map_mem)(dev, mem, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty(), &mut ptr);
    let mut fence = vk::Fence::null();
    let _ = (d.f.create_fence)(dev, &vk::FenceCreateInfo::default(), std::ptr::null(), &mut fence);
    let mut sem = vk::Semaphore::null();
    let _ = (d.f.create_sem)(dev, &vk::SemaphoreCreateInfo::default(), std::ptr::null(), &mut sem);
    Some(Copy { cmd, family, fence, sem, buf, mem, ptr: ptr as *const u8 })
}

/// Convert one row of the swap chain format to BGRA8.
fn convert_row(format: vk::Format, src: &[u8], dst: &mut [u8]) -> bool {
    match format {
        vk::Format::B8G8R8A8_UNORM | vk::Format::B8G8R8A8_SRGB => dst.copy_from_slice(src),
        vk::Format::R8G8B8A8_UNORM | vk::Format::R8G8B8A8_SRGB => {
            for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                d.copy_from_slice(&[s[2], s[1], s[0], s[3]]);
            }
        }
        vk::Format::A2B10G10R10_UNORM_PACK32 | vk::Format::A2R10G10B10_UNORM_PACK32 => {
            let rgb_order = format == vk::Format::A2B10G10R10_UNORM_PACK32;
            for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                let v = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
                let c0 = (v & 0x3ff) >> 2;
                let c1 = (v >> 10 & 0x3ff) >> 2;
                let c2 = (v >> 20 & 0x3ff) >> 2;
                let (r, b) = if rgb_order { (c0, c2) } else { (c2, c0) };
                d.copy_from_slice(&[b as u8, c1 as u8, r as u8, 255]);
            }
        }
        _ => return false,
    }
    true
}

pub(crate) fn supported(format: vk::Format) -> bool {
    convert_row(format, &[0; 4], &mut [0; 4])
}

unsafe extern "system" fn queue_present(queue: vk::Queue, info: *const vk::PresentInfoKHR<'_>) -> vk::Result {
    let k = key(queue);
    let present = with(|s| s.dev.get(&k).map(|d| d.f.queue_present));
    let Some(present) = present else {
        return vk::Result::ERROR_DEVICE_LOST;
    };
    if info.is_null() || (*info).swapchain_count == 0 || !obsr_hook::shmem::wanted() {
        return present(queue, info);
    }
    let inf = &*info;
    let sc = *inf.p_swapchains;
    let idx = *inf.p_image_indices;
    // record + submit the copy, waiting on the app's semaphores
    let staged = with(|s| -> Option<(vk::Semaphore, vk::Fence, *const u8, u32, u32, vk::Format, vk::Device, Fns2)> {
        let State { dev, swap, .. } = s;
        let d = dev.get_mut(&k)?;
        let sw = swap.get_mut(&sc.as_raw())?;
        if !supported(sw.format) {
            return None;
        }
        let family = *d.queues.get(&queue.as_raw())?;
        let (w, h) = (sw.extent.width, sw.extent.height);
        let size = w as u64 * h as u64 * 4;
        if sw.copy.as_ref().map(|c| c.family != family).unwrap_or(true) {
            free_copy(d, sw.copy.take());
            sw.copy = make_copy(d, family, size);
        }
        let c = sw.copy.as_ref()?;
        let img = *sw.images.get(idx as usize)?;
        let dev_h = d.handle;
        let _ = (d.f.reset_cmd)(c.cmd, vk::CommandBufferResetFlags::empty());
        let bi = vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        let _ = (d.f.begin_cmd)(c.cmd, &bi);
        let range = vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .level_count(1)
            .layer_count(1);
        let to_src = vk::ImageMemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::MEMORY_READ)
            .dst_access_mask(vk::AccessFlags::TRANSFER_READ)
            .old_layout(vk::ImageLayout::PRESENT_SRC_KHR)
            .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(img)
            .subresource_range(range);
        (d.f.barrier)(
            c.cmd,
            vk::PipelineStageFlags::ALL_COMMANDS,
            vk::PipelineStageFlags::TRANSFER,
            vk::DependencyFlags::empty(),
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            1,
            &to_src,
        );
        let region = vk::BufferImageCopy::default()
            .image_subresource(vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1))
            .image_extent(vk::Extent3D { width: w, height: h, depth: 1 });
        (d.f.copy)(c.cmd, img, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, c.buf, 1, &region);
        let back = to_src
            .src_access_mask(vk::AccessFlags::TRANSFER_READ)
            .dst_access_mask(vk::AccessFlags::MEMORY_READ)
            .old_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
            .new_layout(vk::ImageLayout::PRESENT_SRC_KHR);
        let host = vk::BufferMemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .dst_access_mask(vk::AccessFlags::HOST_READ)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .buffer(c.buf)
            .size(vk::WHOLE_SIZE);
        (d.f.barrier)(
            c.cmd,
            vk::PipelineStageFlags::TRANSFER,
            vk::PipelineStageFlags::BOTTOM_OF_PIPE | vk::PipelineStageFlags::HOST,
            vk::DependencyFlags::empty(),
            0,
            std::ptr::null(),
            1,
            &host,
            1,
            &back,
        );
        let _ = (d.f.end_cmd)(c.cmd);
        let stages = vec![vk::PipelineStageFlags::ALL_COMMANDS; inf.wait_semaphore_count as usize];
        let submit = vk::SubmitInfo {
            wait_semaphore_count: inf.wait_semaphore_count,
            p_wait_semaphores: inf.p_wait_semaphores,
            p_wait_dst_stage_mask: stages.as_ptr(),
            command_buffer_count: 1,
            p_command_buffers: &c.cmd,
            signal_semaphore_count: 1,
            p_signal_semaphores: &c.sem,
            ..Default::default()
        };
        let _ = (d.f.reset_fences)(dev_h, 1, &c.fence);
        if (d.f.submit)(queue, 1, &submit, c.fence) != vk::Result::SUCCESS {
            return None;
        }
        Some((c.sem, c.fence, c.ptr, w, h, sw.format, dev_h, Fns2 { wait: d.f.wait_fences }))
    });
    let Some((sem, fence, ptr, w, h, format, dev_h, f2)) = staged else {
        return present(queue, info);
    };
    // present waits on our copy instead of the app's semaphores
    let mut pi = *inf;
    pi.wait_semaphore_count = 1;
    pi.p_wait_semaphores = &sem;
    let r = present(queue, &pi);
    if (f2.wait)(dev_h, 1, &fence, vk::TRUE, 500_000_000) == vk::Result::SUCCESS && !ptr.is_null() {
        let pitch = (w * 4) as usize;
        let mut row = vec![0u8; pitch];
        let rows: Vec<Vec<u8>> = (0..h as usize)
            .map(|y| {
                let src = std::slice::from_raw_parts(ptr.add(y * pitch), pitch);
                convert_row(format, src, &mut row);
                row.clone()
            })
            .collect();
        obsr_hook::shmem::write_frame(5, w, h, &|y| rows[y as usize].as_ptr());
    }
    r
}

struct Fns2 {
    wait: vk::PFN_vkWaitForFences,
}
