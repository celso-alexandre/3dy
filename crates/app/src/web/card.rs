use std::collections::HashMap;
use std::os::fd::AsFd;

use ash::vk;
use eframe::egui::TextureId;
use eframe::egui_wgpu::RenderState;
use eframe::wgpu;
use smithay::backend::allocator::dmabuf::{Dmabuf, WeakDmabuf};
use smithay::backend::allocator::{Buffer, Format, Fourcc, Modifier};
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::wayland::dmabuf::get_dmabuf;
use wgpu::hal::api::Vulkan;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

pub fn able(state: &RenderState) -> Option<(u64, Vec<Format>)> {
    let adapter = unsafe { state.adapter.as_hal::<Vulkan>() }?;
    let (instance, device) = (adapter.shared_instance().raw_instance(), adapter.raw_physical_device());
    let mut drm = vk::PhysicalDeviceDrmPropertiesEXT::default();
    let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut drm);
    unsafe { instance.get_physical_device_properties2(device, &mut properties) };
    let node = rustix::fs::makedev(drm.render_major as u32, drm.render_minor as u32);
    let mut count = vk::DrmFormatModifierPropertiesListEXT::default();
    let mut format = vk::FormatProperties2::default().push_next(&mut count);
    unsafe { instance.get_physical_device_format_properties2(device, vk::Format::B8G8R8A8_UNORM, &mut format) };
    let mut found = vec![vk::DrmFormatModifierPropertiesEXT::default(); count.drm_format_modifier_count as usize];
    let mut list = vk::DrmFormatModifierPropertiesListEXT::default().drm_format_modifier_properties(&mut found);
    let mut format = vk::FormatProperties2::default().push_next(&mut list);
    unsafe { instance.get_physical_device_format_properties2(device, vk::Format::B8G8R8A8_UNORM, &mut format) };
    let fits = |one: &&vk::DrmFormatModifierPropertiesEXT| one.drm_format_modifier_plane_count == 1 && one.drm_format_modifier_tiling_features.contains(vk::FormatFeatureFlags::SAMPLED_IMAGE);
    let formats = found.iter().filter(fits).flat_map(|one| [Fourcc::Xrgb8888, Fourcc::Argb8888].map(|code| Format { code, modifier: Modifier::from(one.drm_format_modifier) })).collect();
    Some((node, formats))
}

#[derive(Default)]
pub struct Pictures {
    known: HashMap<WeakDmabuf, (wgpu::Texture, TextureId)>,
}

impl Pictures {
    pub fn show(&mut self, state: &RenderState, buffer: &WlBuffer) -> Result<TextureId, String> {
        let dmabuf = get_dmabuf(buffer).map_err(|_| "a picture in plain memory, not on the card".to_owned())?;
        self.wait(dmabuf);
        self.known.retain(|weak, (_, id)| {
            let stays = !weak.is_gone();
            if !stays {
                state.renderer.write().free_texture(id);
            }
            stays
        });
        if let Some((_, id)) = self.known.get(&dmabuf.weak()) {
            return Ok(*id);
        }
        let texture = import(&state.device, dmabuf)?;
        let id = state.renderer.write().register_native_texture(&state.device, &texture.create_view(&Default::default()), wgpu::FilterMode::Linear);
        self.known.insert(dmabuf.weak(), (texture, id));
        Ok(id)
    }

    fn wait(&mut self, dmabuf: &Dmabuf) {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};
        let handle = dmabuf.handles().next().expect("a plane");
        let handle = handle.as_fd();
        let mut asked = [PollFd::new(&handle, PollFlags::IN)];
        if poll(&mut asked, Some(&Timespec { tv_sec: 0, tv_nsec: 0 })) == Ok(0) {
            let _ = poll(&mut asked, Some(&Timespec { tv_sec: 0, tv_nsec: 12_000_000 }));
        }
    }
}

fn import(device: &wgpu::Device, dmabuf: &Dmabuf) -> Result<wgpu::Texture, String> {
    let size = dmabuf.size();
    let extent = wgpu::Extent3d { width: size.w as u32, height: size.h as u32, depth_or_array_layers: 1 };
    let own = wgpu::hal::TextureDescriptor {
        label: Some("web page"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUses::RESOURCE,
        memory_flags: wgpu::hal::MemoryFlags::empty(),
        view_formats: Vec::new(),
    };
    let file = dmabuf.handles().next().ok_or("no plane")?.try_clone_to_owned().map_err(|error| error.to_string())?;
    let (stride, offset) = (dmabuf.strides().next().unwrap_or(0), dmabuf.offsets().next().unwrap_or(0));
    let texture = {
        let hal = unsafe { device.as_hal::<Vulkan>() }.ok_or("not Vulkan")?;
        unsafe { hal.texture_from_dmabuf_fd(file, &own, dmabuf.format().modifier.into(), stride.into(), offset.into()) }.map_err(|error| error.to_string())?
    };
    let shown = wgpu::TextureDescriptor {
        label: Some("web page"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    };
    Ok(unsafe { device.create_texture_from_hal::<Vulkan>(texture, &shown, wgpu::TextureUses::RESOURCE) })
}
