//! The GPU backend: draws a [`ygg_scene::Scene`] with wgpu.
//!
//! * Fills are **stencil-then-cover** on a 4x MSAA target: the polygon goes into the stencil as
//!   triangle fans (non-zero or even-odd), then a quad draws the paint where the stencil is set.
//! * Strokes and dashes are expanded on the CPU by tiny-skia's stroker (same joins, caps, miter
//!   limits as the CPU backend), then filled non-zero.
//! * Solid colours are uniforms; gradients read a 256-texel ramp from a ramp texture, and the
//!   shader evaluates linear and two-point radial geometry.
//! * Isolated layers, clips, mattes and blend modes render to offscreen layers (MSAA colour +
//!   resolve + stencil) that are composited by fullscreen passes; the 16 blend modes are
//!   computed in the shader against a copy of the backdrop.
//! * Filters (blur, drop shadow) run on a layer grown by their reach: a separable Gaussian per axis
//!   (`blur.wgsl`), and for a shadow the layer's alpha in one colour, moved, blurred and put under it.
//!
//! GPU slot layers are drawn by the host, through [`Renderer::set_slot_painter`].
//!
//! One WGSL shader set serves native Vulkan / Metal / DX12 and browser WebGPU.
//! Not supported yet: negative mask expansion (shrinking a mask), and images other than the
//! PNGs the CPU backend decodes.

mod tess;

use std::collections::HashMap;
use std::num::NonZeroU64;
use tiny_skia as sk;
use wgpu::util::DeviceExt;
use ygg_scene::*;
use ygg_software::Images;

/// The format of the texture a slot painter draws into.
pub const SLOT_FORMAT: wgpu::TextureFormat = FORMAT;

/// What a slot painter gets for one GPU slot of the frame being drawn.
pub struct SlotDraw<'a> {
    pub slot: &'a Slot,
    pub device: &'a wgpu::Device,
    /// Writes to a buffer all land before the frame's commands run: keep a buffer for each `slot.path`.
    pub queue: &'a wgpu::Queue,
    /// Record into this; the renderer submits it with the rest of the frame.
    pub encoder: &'a mut wgpu::CommandEncoder,
    /// A transparent [`SLOT_FORMAT`] texture the size of the picture, taking premultiplied alpha. What is
    /// drawn here is composited with the layer's opacity, inside whatever clips and groups surround the slot.
    pub target: &'a wgpu::TextureView,
    pub width: u32,
    pub height: u32,
}

/// Draws the GPU slots of a frame (see [`SlotDraw`]).
pub type SlotPainter = Box<dyn FnMut(SlotDraw<'_>) + Send>;

const SAMPLES: u32 = 4;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const RAMP_ROWS: u32 = 2048;
const DRAW_BYTES: u64 = 80;
/// Shapes per batch (one pass, one buffer upload).
const BATCH: usize = 4096;

struct Layer {
    size: (u32, u32),
    _msaa: wgpu::Texture,
    msaa_view: wgpu::TextureView,
    resolve: wgpu::Texture,
    resolve_view: wgpu::TextureView,
    _stencil: wgpu::Texture,
    stencil_view: wgpu::TextureView,
}

#[derive(Clone, Copy, PartialEq)]
enum BlitKind {
    Normal,
    DestIn,
    DestOut,
    Xor,
    Replace,
}

struct Pipelines {
    fill_bgl: wgpu::BindGroupLayout,
    stencil_nz: wgpu::RenderPipeline,
    stencil_eo: wgpu::RenderPipeline,
    cover_nz: wgpu::RenderPipeline,
    cover_eo: wgpu::RenderPipeline,
    /// Paints triangles straight away, for convex shapes (they cannot overlap themselves).
    direct: wgpu::RenderPipeline,
    blit_bgl: wgpu::BindGroupLayout,
    blit: HashMap<u8, wgpu::RenderPipeline>,
    image_bgl: wgpu::BindGroupLayout,
    image: wgpu::RenderPipeline,
    warp_bgl: wgpu::BindGroupLayout,
    warp: wgpu::RenderPipeline,
    blur_bgl: wgpu::BindGroupLayout,
    blur: wgpu::RenderPipeline,
}

/// A draw reduced to what the GPU needs: triangles for the stencil, a bounding box, a rule and
/// the paint's uniform.
struct Prepared {
    tris: Vec<[f32; 2]>,
    bbox: [f32; 4],
    even_odd: bool,
    convex: bool,
    uniform: [f32; 20],
}

pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pub adapter_name: String,
    pipes: Pipelines,
    size: (u32, u32),
    layers: Vec<Layer>,
    free: Vec<usize>,
    scratch: Option<wgpu::Texture>,
    ramp: wgpu::Texture,
    ramp_view: wgpu::TextureView,
    ramp_rows: u32,
    /// Rows already uploaded this frame, by the stops they hold.
    ramps: HashMap<Vec<u32>, u32>,
    /// This frame's rows, uploaded in one write before the frame is submitted.
    ramp_data: Vec<u8>,
    linear: wgpu::Sampler,
    nearest: wgpu::Sampler,
    pictures: HashMap<(usize, u32), (wgpu::Texture, wgpu::TextureView)>,
    presenters: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    painter: Option<SlotPainter>,
}

fn premul_blend() -> wgpu::BlendState {
    let c = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add };
    wgpu::BlendState { color: c, alpha: c }
}

fn blend_of(kind: BlitKind) -> Option<wgpu::BlendState> {
    use wgpu::BlendFactor as F;
    let both = |s, d| {
        let c = wgpu::BlendComponent { src_factor: s, dst_factor: d, operation: wgpu::BlendOperation::Add };
        Some(wgpu::BlendState { color: c, alpha: c })
    };
    match kind {
        BlitKind::Normal => Some(premul_blend()),
        BlitKind::DestIn => both(F::Zero, F::SrcAlpha),
        BlitKind::DestOut => both(F::Zero, F::OneMinusSrcAlpha),
        BlitKind::Xor => both(F::OneMinusDstAlpha, F::OneMinusSrcAlpha),
        BlitKind::Replace => None,
    }
}

impl Renderer {
    /// A renderer on the machine's GPU. Vulkan is requested on Linux; the instance picks the
    /// native backend elsewhere. Not in the browser, which cannot block: use [`Renderer::request`].
    #[cfg(not(target_arch = "wasm32"))]
    pub fn new() -> Result<Renderer, String> {
        let backends = if cfg!(target_os = "linux") { wgpu::Backends::VULKAN } else { wgpu::Backends::PRIMARY };
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor { backends, ..wgpu::InstanceDescriptor::new_without_display_handle() });
        pollster::block_on(Self::request(&instance, None)).map(|(r, _)| r)
    }

    /// A renderer on `instance`'s GPU, able to present to `surface` if one is given. Also returns
    /// the adapter, which the caller needs to configure that surface.
    pub async fn request(instance: &wgpu::Instance, surface: Option<&wgpu::Surface<'_>>) -> Result<(Renderer, wgpu::Adapter), String> {
        let adapter = instance.request_adapter(&wgpu::RequestAdapterOptions { compatible_surface: surface, ..Default::default() }).await.map_err(|e| e.to_string())?;
        let adapter_name = adapter.get_info().name;
        // WebGPU's default limits: nothing here may need more.
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor { required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()), ..Default::default() })
            .await
            .map_err(|e| e.to_string())?;
        Ok((Self::with_device(device, queue, adapter_name), adapter))
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    /// Say how GPU slots are drawn (`None`: they stay empty). Element slots are never drawn here.
    pub fn set_slot_painter(&mut self, painter: Option<SlotPainter>) {
        self.painter = painter;
    }

    /// Draw a frame into `view` (a surface's current texture, of the scene's size and `format`)
    /// and submit it. Does not wait.
    pub fn present(&mut self, scene: &Scene, images: &Images, view: &wgpu::TextureView, format: wgpu::TextureFormat) {
        let (mut enc, root) = self.encode(scene, images);
        if !self.presenters.contains_key(&format) {
            let pipeline = self.pipes.presenter(&self.device, format);
            self.presenters.insert(format, pipeline);
        }
        let params = [1.0f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let ubuf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("present"), contents: bytemuck::cast_slice(&params), usage: wgpu::BufferUsages::UNIFORM });
        let src = &self.layers[root].resolve_view;
        let bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.pipes.blit_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.nearest) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(src) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(src) },
            ],
        });
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("present"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store } })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.presenters[&format]);
        pass.set_bind_group(0, &bg, &[]);
        pass.draw(0..3, 0..1);
        drop(pass);
        self.queue.submit([enc.finish()]);
    }

    pub fn with_device(device: wgpu::Device, queue: wgpu::Queue, adapter_name: String) -> Renderer {
        let pipes = Pipelines::new(&device);
        let ramp = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ramp"),
            size: wgpu::Extent3d { width: 256, height: RAMP_ROWS, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let ramp_view = ramp.create_view(&Default::default());
        let mk = |f| device.create_sampler(&wgpu::SamplerDescriptor { mag_filter: f, min_filter: f, ..Default::default() });
        let (linear, nearest) = (mk(wgpu::FilterMode::Linear), mk(wgpu::FilterMode::Nearest));
        Renderer { device, queue, adapter_name, pipes, size: (0, 0), layers: Vec::new(), free: Vec::new(), scratch: None, ramp, ramp_view, ramp_rows: 0, ramps: HashMap::new(), ramp_data: Vec::new(), linear, nearest, pictures: HashMap::new(), presenters: HashMap::new(), painter: None }
    }

    fn resize(&mut self, w: u32, h: u32) {
        if self.size == (w, h) {
            return;
        }
        self.size = (w, h);
        self.layers.clear();
        self.free.clear();
        self.scratch = Some(self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("backdrop"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        }));
    }

    fn make_layer(&self) -> Layer {
        let size = wgpu::Extent3d { width: self.size.0, height: self.size.1, depth_or_array_layers: 1 };
        let tex = |label, samples, format, usage| {
            self.device.create_texture(&wgpu::TextureDescriptor { label: Some(label), size, mip_level_count: 1, sample_count: samples, dimension: wgpu::TextureDimension::D2, format, usage, view_formats: &[], texture_binding_view_dimension: None })
        };
        let msaa = tex("layer", SAMPLES, FORMAT, wgpu::TextureUsages::RENDER_ATTACHMENT);
        let resolve = tex("layer-resolve", 1, FORMAT, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC);
        let stencil = tex("layer-stencil", SAMPLES, wgpu::TextureFormat::Stencil8, wgpu::TextureUsages::RENDER_ATTACHMENT);
        Layer { size: self.size, msaa_view: msaa.create_view(&Default::default()), _msaa: msaa, resolve_view: resolve.create_view(&Default::default()), resolve, stencil_view: stencil.create_view(&Default::default()), _stencil: stencil }
    }

    /// A transparent layer, from the pool.
    fn alloc(&mut self, enc: &mut wgpu::CommandEncoder) -> usize {
        // Layers come in the picture's size and, for filtered layers, grown sizes (see `isolated`).
        let found = self.free.iter().rposition(|&i| self.layers[i].size == self.size).map(|k| self.free.remove(k));
        let i = match found {
            Some(i) => i,
            None => {
                let l = self.make_layer();
                self.layers.push(l);
                self.layers.len() - 1
            }
        };
        let l = &self.layers[i];
        drop(enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &l.msaa_view, depth_slice: None, resolve_target: Some(&l.resolve_view), ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store } })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment { view: &l.stencil_view, depth_ops: None, stencil_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0), store: wgpu::StoreOp::Store }) }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        }));
        i
    }

    fn release(&mut self, i: usize) {
        self.free.push(i);
    }

    /// Draw a scene; the result is premultiplied RGBA like the CPU backend's.
    fn encode(&mut self, scene: &Scene, images: &Images) -> (wgpu::CommandEncoder, usize) {
        self.resize(scene.width.max(1), scene.height.max(1));
        self.ramp_rows = 0;
        self.ramps.clear();
        self.ramp_data.clear();
        self.free = (0..self.layers.len()).collect();
        let mut enc = self.device.create_command_encoder(&Default::default());
        let root = self.alloc(&mut enc);
        self.draw_nodes(&mut enc, root, &scene.nodes, images);
        if self.ramp_rows > 0 {
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: &self.ramp, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                &self.ramp_data,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(256 * 4), rows_per_image: Some(self.ramp_rows) },
                wgpu::Extent3d { width: 256, height: self.ramp_rows, depth_or_array_layers: 1 },
            );
        }
        (enc, root)
    }

    /// Draw a frame and wait for the GPU to finish it, without reading the picture back
    /// (what a presenter costs; used to time drawing on its own).
    pub fn draw(&mut self, scene: &Scene, images: &Images) {
        let (enc, _) = self.encode(scene, images);
        self.queue.submit([enc.finish()]);
        self.device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
    }

    pub fn render(&mut self, scene: &Scene, images: &Images) -> sk::Pixmap {
        let (w, h) = (scene.width.max(1), scene.height.max(1));
        let (mut enc, root) = self.encode(scene, images);

        let row = (w * 4).div_ceil(256) * 256;
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("readback"), size: (row * h) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &self.layers[root].resolve, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.queue.submit([enc.finish()]);
        let slice = buf.slice(..);
        slice.map_async(wgpu::MapMode::Read, |r| r.expect("map readback"));
        self.device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
        let data = slice.get_mapped_range().expect("mapped range");
        let mut out = sk::Pixmap::new(w, h).unwrap();
        for y in 0..h as usize {
            out.data_mut()[y * w as usize * 4..(y + 1) * w as usize * 4].copy_from_slice(&data[y * row as usize..y * row as usize + w as usize * 4]);
        }
        drop(data);
        buf.unmap();
        out
    }

    // ─── Node walking ────────────────────────────────────────────────────

    fn draw_nodes(&mut self, enc: &mut wgpu::CommandEncoder, target: usize, nodes: &[Node], images: &Images) {
        let mut batch: Vec<Prepared> = Vec::new();
        for node in nodes {
            match node {
                Node::Draw(d) if d.blend != Blend::Normal => {
                    self.flush(enc, target, &mut batch);
                    let child = self.alloc(enc);
                    let plain = Draw { shape: d.shape.clone(), transform: d.transform, paint: d.paint.clone(), alpha: d.alpha, blend: Blend::Normal };
                    self.draw_nodes(enc, child, &[Node::Draw(plain)], images);
                    self.composite(enc, target, child, 1.0, d.blend);
                    self.release(child);
                }
                Node::Draw(d) => {
                    if let Shape::Image { index, w, h } = &d.shape {
                        self.flush(enc, target, &mut batch);
                        self.draw_image(enc, target, d, *index, *w, *h, images);
                    } else if let Some(p) = self.prepare(d) {
                        batch.push(p);
                        if batch.len() >= BATCH {
                            self.flush(enc, target, &mut batch);
                        }
                    }
                }
                Node::Clip(c) => {
                    self.flush(enc, target, &mut batch);
                    let child = self.alloc(enc);
                    self.draw_nodes(enc, child, &c.body, images);
                    let mask = self.alloc(enc);
                    self.fill_white(enc, mask, &tess::flatten(&c.contours, &c.transform));
                    self.blit(enc, child, mask, BlitKind::DestIn, 1.0, false, false, 0, None);
                    self.composite(enc, target, child, 1.0, Blend::Normal);
                    self.release(mask);
                    self.release(child);
                }
                Node::Isolated(iso) => {
                    self.flush(enc, target, &mut batch);
                    self.isolated(enc, target, iso, images);
                }
                Node::Plane(plane) => {
                    self.flush(enc, target, &mut batch);
                    let child = self.alloc(enc);
                    self.draw_nodes(enc, child, &plane.body, images);
                    self.warp(enc, target, child, plane);
                    self.release(child);
                }
                Node::Slot(slot) => {
                    if slot.kind != SlotKind::Gpu || self.painter.is_none() {
                        continue; // the host's UI, or nothing to draw it with
                    }
                    self.flush(enc, target, &mut batch);
                    let child = self.alloc(enc);
                    if let Some(paint) = self.painter.as_mut() {
                        paint(SlotDraw { slot, device: &self.device, queue: &self.queue, encoder: enc, target: &self.layers[child].resolve_view, width: self.size.0, height: self.size.1 });
                    }
                    self.composite(enc, target, child, slot.opacity, Blend::Normal);
                    self.release(child);
                }
            }
        }
        self.flush(enc, target, &mut batch);
    }

    fn isolated(&mut self, enc: &mut wgpu::CommandEncoder, target: usize, iso: &Isolated, images: &Images) {
        if !iso.filters.is_empty() {
            // Filters take in what lies just outside the picture: draw on a layer grown by their reach.
            let pad = iso.filters.iter().map(Filter::reach).sum::<f32>().ceil() as u32;
            let mut node = Node::Isolated(iso.clone());
            if pad > 0 && translate(std::slice::from_mut(&mut node), pad as f64, pad as f64) {
                let Node::Isolated(moved) = node else { unreachable!() };
                let size = self.size;
                self.size = (size.0 + 2 * pad, size.1 + 2 * pad);
                let child = self.layer_alone(enc, &moved, images);
                self.size = size;
                self.composite_at(enc, target, child, iso.opacity.clamp(0.0, 1.0), iso.blend, pad as f32);
                self.release(child);
                return;
            }
        }
        let child = self.layer_alone(enc, iso, images);
        self.composite(enc, target, child, iso.opacity.clamp(0.0, 1.0), iso.blend);
        self.release(child);
    }

    /// The layer on its own: content, masks, filters, matte (src/player/render.ts `flatten`).
    fn layer_alone(&mut self, enc: &mut wgpu::CommandEncoder, iso: &Isolated, images: &Images) -> usize {
        let mut child = self.alloc(enc);
        self.draw_nodes(enc, child, &iso.body, images);
        if !iso.masks.is_empty() {
            let acc = self.alloc(enc);
            if matches!(iso.masks[0].mode, MaskMode::Subtract | MaskMode::Intersect) {
                let (w, h) = (self.size.0 as f32, self.size.1 as f32);
                self.fill_white(enc, acc, &[vec![[0.0, 0.0], [w, 0.0], [w, h], [0.0, h]]]);
            }
            for m in &iso.masks {
                let cov = self.alloc(enc);
                if let Some(c) = &m.contour {
                    let mut polys = tess::flatten(std::slice::from_ref(c), &m.transform);
                    if m.expansion > 0.0 {
                        // Growing: add the outline stroked 2x wide.
                        let st = StrokeStyle { width: m.expansion * 2.0, cap: Cap::Butt, join: Join::Round, miter_limit: None, dash: None };
                        polys.extend(tess::stroke(std::slice::from_ref(c), &st, &m.transform));
                    }
                    self.fill_white_polys(enc, cov, &polys);
                }
                let kind = match m.mode {
                    MaskMode::Add => BlitKind::Normal,
                    MaskMode::Subtract => BlitKind::DestOut,
                    MaskMode::Intersect => BlitKind::DestIn,
                    MaskMode::Difference => BlitKind::Xor,
                };
                self.blit(enc, acc, cov, kind, m.opacity.clamp(0.0, 1.0), false, m.inverted, 0, None);
                self.release(cov);
            }
            self.blit(enc, child, acc, BlitKind::DestIn, 1.0, false, false, 0, None);
            self.release(acc);
        }
        for f in &iso.filters {
            child = self.filter(enc, child, f);
        }
        if let Some(m) = &iso.matte {
            let ml = self.alloc(enc);
            self.draw_nodes(enc, ml, &m.source, images);
            let (kind, luma, invert) = match m.kind {
                MatteKind::Alpha => (BlitKind::DestIn, false, false),
                MatteKind::InvertedAlpha => (BlitKind::DestOut, false, false),
                MatteKind::Luma => (BlitKind::DestIn, true, false),
                MatteKind::InvertedLuma => (BlitKind::DestIn, true, true),
            };
            self.blit(enc, child, ml, kind, 1.0, luma, invert, 0, None);
            self.release(ml);
        }
        child
    }

    /// One filter on `layer`; returns the layer holding the result (`layer` itself is released if replaced).
    fn filter(&mut self, enc: &mut wgpu::CommandEncoder, layer: usize, f: &Filter) -> usize {
        match *f {
            Filter::Blur { sx, sy } => {
                let mut out = layer;
                for (dir, sigma) in [([1.0, 0.0], sx), ([0.0, 1.0], sy)] {
                    if sigma > 0.05 {
                        let next = self.alloc(enc);
                        self.blur_pass(enc, next, out, [dir[0], dir[1], sigma, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
                        self.release(out);
                        out = next;
                    }
                }
                out
            }
            Filter::Shadow { rgba, sigma, dx, dy } => {
                let a = rgba[3];
                let mut shadow = self.alloc(enc);
                self.blur_pass(enc, shadow, layer, [0.0, 0.0, 0.0, 1.0, rgba[0] * a, rgba[1] * a, rgba[2] * a, a, dx, dy, 0.0, 0.0]);
                shadow = self.filter(enc, shadow, &Filter::Blur { sx: sigma, sy: sigma });
                self.blit(enc, shadow, layer, BlitKind::Normal, 1.0, false, false, 0, None);
                self.release(layer);
                shadow
            }
        }
    }

    fn blur_pass(&self, enc: &mut wgpu::CommandEncoder, target: usize, src: usize, params: [f32; 12]) {
        let ubuf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("blur"), contents: bytemuck::cast_slice(&params), usage: wgpu::BufferUsages::UNIFORM });
        let bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.pipes.blur_bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() }, wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&self.layers[src].resolve_view) }],
        });
        let l = &self.layers[target];
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("blur"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &l.msaa_view, depth_slice: None, resolve_target: Some(&l.resolve_view), ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipes.blur);
        pass.set_bind_group(0, &bg, &[]);
        pass.draw(0..3, 0..1);
    }

    // ─── Paint and batching ──────────────────────────────────────────────

    fn prepare(&mut self, d: &Draw) -> Option<Prepared> {
        let polys = match &d.shape {
            Shape::Fill { contours, .. } => tess::flatten(contours, &d.transform),
            Shape::Stroke { contours, style } => tess::stroke(contours, style, &d.transform),
            Shape::Rect { w, h } => tess::rect(*w, *h, &d.transform),
            Shape::Image { .. } => return None,
        };
        let even_odd = matches!(&d.shape, Shape::Fill { rule: FillRule::EvenOdd, .. });
        let (tris, bbox) = tess::fan(&polys)?;
        let uniform = self.paint_uniform(d)?;
        let convex = polys.len() == 1 && tess::is_convex(&polys[0]);
        Some(Prepared { tris, bbox, even_odd, convex, uniform })
    }

    /// The ramp texture row holding `stops`, uploading it the first time a frame asks.
    fn ramp_row(&mut self, stops: &[Stop]) -> Option<u32> {
        let key: Vec<u32> = stops.iter().flat_map(|s| [s.position.to_bits(), s.rgba[0].to_bits(), s.rgba[1].to_bits(), s.rgba[2].to_bits(), s.rgba[3].to_bits()]).collect();
        if let Some(&row) = self.ramps.get(&key) {
            return Some(row);
        }
        if self.ramp_rows >= RAMP_ROWS {
            return None;
        }
        let row = self.ramp_rows;
        self.ramp_rows += 1;
        for i in 0..256 {
            let c = sample_stops(stops, i as f32 / 255.0);
            self.ramp_data.extend(c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8));
        }
        self.ramps.insert(key, row);
        Some(row)
    }

    fn paint_uniform(&mut self, d: &Draw) -> Option<[f32; 20]> {
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let alpha = d.alpha.clamp(0.0, 1.0);
        let solid = |rgba: [f32; 4]| -> [f32; 20] {
            let a = rgba[3] * alpha;
            [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, rgba[0] * a, rgba[1] * a, rgba[2] * a, a, 0.0, 0.0, 0.0, 0.0, 0.0, alpha, w, h]
        };
        let stops = match &d.paint {
            Paint::Solid([r, g, b]) => return Some(solid([*r as f32 / 255.0, *g as f32 / 255.0, *b as f32 / 255.0, 1.0])),
            Paint::Linear { stops, .. } | Paint::Radial { stops, .. } => stops,
        };
        match stops.len() {
            0 => return None,
            1 => return Some(solid(stops[0].rgba)),
            _ => {}
        }
        let inv = d.transform.invert()?;
        let Some(row) = self.ramp_row(stops) else {
            // Out of ramp rows this frame: the last stop stands in.
            return Some(solid(stops[stops.len() - 1].rgba));
        };
        let mut u = [0.0f32; 20];
        u[0] = inv.a as f32;
        u[1] = inv.b as f32;
        u[2] = inv.c as f32;
        u[3] = inv.d as f32;
        u[4] = inv.e as f32;
        u[5] = inv.f as f32;
        u[7] = row as f32;
        match &d.paint {
            Paint::Linear { from, to, .. } => {
                u[6] = 1.0;
                u[12..16].copy_from_slice(&[from[0] as f32, from[1] as f32, to[0] as f32, to[1] as f32]);
            }
            Paint::Radial { focal, center, radius, .. } => {
                u[6] = 2.0;
                u[12..16].copy_from_slice(&[focal[0] as f32, focal[1] as f32, center[0] as f32, center[1] as f32]);
                u[16] = *radius as f32;
            }
            Paint::Solid(_) => {}
        }
        u[17] = alpha;
        u[18] = w;
        u[19] = h;
        Some(u)
    }

    /// One render pass for a run of plain draws.
    fn flush(&self, enc: &mut wgpu::CommandEncoder, target: usize, batch: &mut Vec<Prepared>) {
        if batch.is_empty() {
            return;
        }
        // A vertex is a position and the index of its shape in `draws`.
        let mut verts: Vec<[u32; 3]> = Vec::new();
        let mut ranges = Vec::with_capacity(batch.len());
        let mut draws: Vec<f32> = Vec::with_capacity(batch.len() * 20);
        for (i, p) in batch.iter().enumerate() {
            let vertex = |q: [f32; 2]| [q[0].to_bits(), q[1].to_bits(), i as u32];
            let start = verts.len() as u32;
            verts.extend(p.tris.iter().map(|&q| vertex(q)));
            let mid = verts.len() as u32;
            if !p.convex {
                let [x0, y0, x1, y1] = [p.bbox[0] - 1.0, p.bbox[1] - 1.0, p.bbox[2] + 1.0, p.bbox[3] + 1.0];
                verts.extend([[x0, y0], [x1, y0], [x1, y1], [x0, y0], [x1, y1], [x0, y1]].map(vertex));
            }
            ranges.push((start, mid, verts.len() as u32));
            // Layout: see fill.wgsl (Draw). `uniform` is already in that order, with the colour at
            // 8..12 and the frame size at 18..20.
            draws.extend_from_slice(&p.uniform);
        }
        let vbuf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("verts"), contents: bytemuck::cast_slice(&verts), usage: wgpu::BufferUsages::VERTEX });
        let sbuf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("draws"), contents: bytemuck::cast_slice(&draws), usage: wgpu::BufferUsages::STORAGE });
        let bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.pipes.fill_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: sbuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.linear) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&self.ramp_view) },
            ],
        });
        let l = &self.layers[target];
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("fills"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &l.msaa_view, depth_slice: None, resolve_target: Some(&l.resolve_view), ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment { view: &l.stencil_view, depth_ops: None, stencil_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store }) }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_vertex_buffer(0, vbuf.slice(..));
        pass.set_bind_group(0, &bg, &[]);
        pass.set_stencil_reference(0);
        let mut i = 0;
        while i < batch.len() {
            let (a, b, c) = ranges[i];
            if batch[i].convex {
                // The whole run of convex shapes in one call; triangle order keeps painter's order.
                let mut end = i + 1;
                while end < batch.len() && batch[end].convex {
                    end += 1;
                }
                pass.set_pipeline(&self.pipes.direct);
                pass.draw(a..ranges[end - 1].2, 0..1);
                i = end;
            } else {
                let eo = batch[i].even_odd;
                pass.set_pipeline(if eo { &self.pipes.stencil_eo } else { &self.pipes.stencil_nz });
                pass.draw(a..b, 0..1);
                pass.set_pipeline(if eo { &self.pipes.cover_eo } else { &self.pipes.cover_nz });
                pass.draw(b..c, 0..1);
                i += 1;
            }
        }
        drop(pass);
        batch.clear();
    }

    fn fill_white(&mut self, enc: &mut wgpu::CommandEncoder, target: usize, polys: &[tess::Polygon]) {
        self.fill_white_polys(enc, target, polys);
    }

    fn fill_white_polys(&mut self, enc: &mut wgpu::CommandEncoder, target: usize, polys: &[tess::Polygon]) {
        let Some((tris, bbox)) = tess::fan(polys) else { return };
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let uniform = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, w, h];
        // Masks and clips are non-zero fills, like canvas clip().
        let mut batch = vec![Prepared { tris, bbox, even_odd: false, convex: false, uniform }];
        self.flush(enc, target, &mut batch);
    }

    // ─── Whole-layer passes ──────────────────────────────────────────────

    #[allow(clippy::too_many_arguments)]
    fn blit(&self, enc: &mut wgpu::CommandEncoder, target: usize, src: usize, kind: BlitKind, opacity: f32, luma: bool, invert: bool, mode: u32, backdrop: Option<&wgpu::TextureView>) {
        self.blit_at(enc, target, src, kind, opacity, luma, invert, mode, backdrop, 0.0);
    }

    /// `blit`, reading `src` `offset` pixels right of and below the target pixel (a grown layer's margin).
    fn blit_at(&self, enc: &mut wgpu::CommandEncoder, target: usize, src: usize, kind: BlitKind, opacity: f32, luma: bool, invert: bool, mode: u32, backdrop: Option<&wgpu::TextureView>, offset: f32) {
        let params = [opacity, luma as u32 as f32, invert as u32 as f32, mode as f32, offset, offset, 0.0, 0.0];
        let ubuf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("blit"), contents: bytemuck::cast_slice(&params), usage: wgpu::BufferUsages::UNIFORM });
        let src_view = &self.layers[src].resolve_view;
        let bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.pipes.blit_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.nearest) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(src_view) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(backdrop.unwrap_or(src_view)) },
            ],
        });
        let l = &self.layers[target];
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("blit"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &l.msaa_view, depth_slice: None, resolve_target: Some(&l.resolve_view), ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipes.blit[&(kind as u8)]);
        pass.set_bind_group(0, &bg, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Composite `src` onto `target` with opacity and a blend mode.
    fn composite(&mut self, enc: &mut wgpu::CommandEncoder, target: usize, src: usize, opacity: f32, blend: Blend) {
        self.composite_at(enc, target, src, opacity, blend, 0.0);
    }

    fn composite_at(&mut self, enc: &mut wgpu::CommandEncoder, target: usize, src: usize, opacity: f32, blend: Blend, offset: f32) {
        if blend == Blend::Normal {
            self.blit_at(enc, target, src, BlitKind::Normal, opacity, false, false, 0, None, offset);
            return;
        }
        if self.scratch.as_ref().is_none_or(|t| (t.width(), t.height()) != self.size) {
            self.scratch = Some(self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("backdrop"),
                size: wgpu::Extent3d { width: self.size.0, height: self.size.1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            }));
        }
        let scratch = self.scratch.as_ref().unwrap();
        enc.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo { texture: &self.layers[target].resolve, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyTextureInfo { texture: scratch, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::Extent3d { width: self.size.0, height: self.size.1, depth_or_array_layers: 1 },
        );
        let view = scratch.create_view(&Default::default());
        self.blit_at(enc, target, src, BlitKind::Replace, opacity, false, false, blend as u32, Some(&view), offset);
    }

    /// Draw the part of `src` a plane covers onto `target`, through its perspective matrix.
    fn warp(&self, enc: &mut wgpu::CommandEncoder, target: usize, src: usize, plane: &Plane) {
        let m = &plane.matrix;
        let column = |i: usize| [m[i] as f32, m[3 + i] as f32, m[6 + i] as f32, 0.0];
        let u: [[f32; 4]; 4] = [column(0), column(1), column(2), [self.size.0 as f32, self.size.1 as f32, plane.width as f32, plane.height as f32]];
        let ubuf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("warp"), contents: bytemuck::cast_slice(&u), usage: wgpu::BufferUsages::UNIFORM });
        let bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.pipes.warp_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.linear) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&self.layers[src].resolve_view) },
            ],
        });
        let l = &self.layers[target];
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("warp"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &l.msaa_view, depth_slice: None, resolve_target: Some(&l.resolve_view), ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipes.warp);
        pass.set_bind_group(0, &bg, &[]);
        pass.draw(0..6, 0..1);
    }

    // ─── Pictures ────────────────────────────────────────────────────────

    #[allow(clippy::too_many_arguments)]
    fn draw_image(&mut self, enc: &mut wgpu::CommandEncoder, target: usize, d: &Draw, index: usize, w: f64, h: f64, images: &Images) {
        let natural = match images.0.get(index) {
            Some(Some(p)) => p.width(),
            _ => return,
        };
        let level = Images::level_for(&d.transform, w, natural);
        let key = (index, level);
        if !self.pictures.contains_key(&key) {
            let Some(pic) = images.picture(index, level).or_else(|| images.picture(index, 0)) else { return };
            let tex = self.device.create_texture_with_data(
                &self.queue,
                &wgpu::TextureDescriptor { label: Some("picture"), size: wgpu::Extent3d { width: pic.width(), height: pic.height(), depth_or_array_layers: 1 }, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format: FORMAT, usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST, view_formats: &[], texture_binding_view_dimension: None },
                wgpu::util::TextureDataOrder::LayerMajor,
                pic.data(),
            );
            let view = tex.create_view(&Default::default());
            self.pictures.insert(key, (tex, view));
        }
        let (_, view) = &self.pictures[&key];
        let q = tess::rect(w, h, &d.transform).remove(0);
        let uv = [[0.0f32, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let order = [0usize, 1, 2, 0, 2, 3];
        let verts: Vec<[f32; 4]> = order.iter().map(|&k| [q[k][0], q[k][1], uv[k][0], uv[k][1]]).collect();
        let vbuf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("image"), contents: bytemuck::cast_slice(&verts), usage: wgpu::BufferUsages::VERTEX });
        let u = [self.size.0 as f32, self.size.1 as f32, d.alpha.clamp(0.0, 1.0), 0.0];
        let ubuf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("image"), contents: bytemuck::cast_slice(&u), usage: wgpu::BufferUsages::UNIFORM });
        let bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.pipes.image_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.linear) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(view) },
            ],
        });
        let l = &self.layers[target];
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("image"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &l.msaa_view, depth_slice: None, resolve_target: Some(&l.resolve_view), ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipes.image);
        pass.set_bind_group(0, &bg, &[]);
        pass.set_vertex_buffer(0, vbuf.slice(..));
        pass.draw(0..6, 0..1);
    }
}

/// The colour (straight, 0..1) at `t`: stops interpolated, clamped at both ends.
fn sample_stops(stops: &[Stop], t: f32) -> [f32; 4] {
    if t <= stops[0].position {
        return stops[0].rgba;
    }
    for k in 1..stops.len() {
        if t <= stops[k].position {
            let (a, b) = (&stops[k - 1], &stops[k]);
            let f = if b.position > a.position { (t - a.position) / (b.position - a.position) } else { 1.0 };
            let mut c = [0.0; 4];
            for i in 0..4 {
                c[i] = a.rgba[i] + (b.rgba[i] - a.rgba[i]) * f;
            }
            return c;
        }
    }
    stops[stops.len() - 1].rgba
}

impl Pipelines {
    /// The last step to a surface: the finished layer copied as it is.
    fn presenter(&self, device: &wgpu::Device, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("present"), source: wgpu::ShaderSource::Wgsl(include_str!("blit.wgsl").into()) });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&self.blit_bgl)], immediate_size: 0 });
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("present"),
            layout: Some(&layout),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fs_plain"), compilation_options: Default::default(), targets: &[Some(format.into())] }),
            multiview_mask: None,
            cache: None,
        })
    }

    fn new(device: &wgpu::Device) -> Pipelines {
        let module = |label, src: &str| device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(label), source: wgpu::ShaderSource::Wgsl(src.into()) });
        let fill = module("fill", include_str!("fill.wgsl"));
        let blitm = module("blit", include_str!("blit.wgsl"));
        let imagem = module("image", include_str!("image.wgsl"));

        let uniform = |binding, dynamic, size| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::VERTEX_FRAGMENT, ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: dynamic, min_binding_size: NonZeroU64::new(size) }, count: None };
        let sampler = |binding| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None };
        let texture = |binding| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }, count: None };
        let layout = |bgl: &wgpu::BindGroupLayout| device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(bgl)], immediate_size: 0 });

        let fill_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("fill"), entries: &[wgpu::BindGroupLayoutEntry { binding: 0, visibility: wgpu::ShaderStages::VERTEX_FRAGMENT, ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: NonZeroU64::new(DRAW_BYTES) }, count: None }, sampler(1), texture(2)] });
        let blit_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("blit"), entries: &[uniform(0, false, 32), sampler(1), texture(2), texture(3)] });
        let image_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("image"), entries: &[uniform(0, false, 16), sampler(1), texture(2)] });

        let multisample = wgpu::MultisampleState { count: SAMPLES, mask: !0, alpha_to_coverage_enabled: false };
        let prim = wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, cull_mode: None, ..Default::default() };
        let attrs = [
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 0, shader_location: 0 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Uint32, offset: 8, shader_location: 1 },
        ];
        let pos_layout = wgpu::VertexBufferLayout { array_stride: 12, step_mode: wgpu::VertexStepMode::Vertex, attributes: &attrs };

        let face = |pass_op| wgpu::StencilFaceState { compare: wgpu::CompareFunction::Always, fail_op: wgpu::StencilOperation::Keep, depth_fail_op: wgpu::StencilOperation::Keep, pass_op };
        let ds = |front: wgpu::StencilFaceState, back: wgpu::StencilFaceState, read_mask: u32| wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Stencil8,
            depth_write_enabled: None,
            depth_compare: None,
            stencil: wgpu::StencilState { front, back, read_mask, write_mask: 0xFF },
            bias: Default::default(),
        };
        let fill_layout = layout(&fill_bgl);
        let make_fill = |label, ds: wgpu::DepthStencilState, write: wgpu::ColorWrites, blend: Option<wgpu::BlendState>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&fill_layout),
                vertex: wgpu::VertexState { module: &fill, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[Some(pos_layout.clone())] },
                primitive: prim,
                depth_stencil: Some(ds),
                multisample,
                fragment: Some(wgpu::FragmentState { module: &fill, entry_point: Some("fs"), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format: FORMAT, blend, write_mask: write })] }),
                multiview_mask: None,
                cache: None,
            })
        };
        use wgpu::StencilOperation as Op;
        let stencil_nz = make_fill("stencil-nz", ds(face(Op::IncrementWrap), face(Op::DecrementWrap), 0xFF), wgpu::ColorWrites::empty(), None);
        let stencil_eo = make_fill("stencil-eo", ds(face(Op::Invert), face(Op::Invert), 0xFF), wgpu::ColorWrites::empty(), None);
        let cover = |read_mask| {
            let f = wgpu::StencilFaceState { compare: wgpu::CompareFunction::NotEqual, fail_op: Op::Keep, depth_fail_op: Op::Keep, pass_op: Op::Zero };
            ds(f, f, read_mask)
        };
        let cover_nz = make_fill("cover-nz", cover(0xFF), wgpu::ColorWrites::ALL, Some(premul_blend()));
        let cover_eo = make_fill("cover-eo", cover(0x01), wgpu::ColorWrites::ALL, Some(premul_blend()));
        let always = wgpu::StencilFaceState { compare: wgpu::CompareFunction::Always, fail_op: Op::Keep, depth_fail_op: Op::Keep, pass_op: Op::Keep };
        let direct = make_fill("direct", ds(always, always, 0xFF), wgpu::ColorWrites::ALL, Some(premul_blend()));

        let blit_layout = layout(&blit_bgl);
        let mut blit = HashMap::new();
        for kind in [BlitKind::Normal, BlitKind::DestIn, BlitKind::DestOut, BlitKind::Xor, BlitKind::Replace] {
            let entry = if kind == BlitKind::Replace { "fs_blend" } else { "fs_plain" };
            blit.insert(
                kind as u8,
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("blit"),
                    layout: Some(&blit_layout),
                    vertex: wgpu::VertexState { module: &blitm, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
                    primitive: prim,
                    depth_stencil: None,
                    multisample,
                    fragment: Some(wgpu::FragmentState { module: &blitm, entry_point: Some(entry), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format: FORMAT, blend: blend_of(kind), write_mask: wgpu::ColorWrites::ALL })] }),
                    multiview_mask: None,
                    cache: None,
                }),
            );
        }

        let image_attrs = [
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 0, shader_location: 0 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 8, shader_location: 1 },
        ];
        let image_layout = layout(&image_bgl);
        let image = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("image"),
            layout: Some(&image_layout),
            vertex: wgpu::VertexState { module: &imagem, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[Some(wgpu::VertexBufferLayout { array_stride: 16, step_mode: wgpu::VertexStepMode::Vertex, attributes: &image_attrs })] },
            primitive: prim,
            depth_stencil: None,
            multisample,
            fragment: Some(wgpu::FragmentState { module: &imagem, entry_point: Some("fs"), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format: FORMAT, blend: Some(premul_blend()), write_mask: wgpu::ColorWrites::ALL })] }),
            multiview_mask: None,
            cache: None,
        });

        let warpm = module("warp", include_str!("warp.wgsl"));
        let warp_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("warp"), entries: &[uniform(0, false, 64), sampler(1), texture(2)] });
        let warp_layout = layout(&warp_bgl);
        let warp = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("warp"),
            layout: Some(&warp_layout),
            vertex: wgpu::VertexState { module: &warpm, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            primitive: prim,
            depth_stencil: None,
            multisample,
            fragment: Some(wgpu::FragmentState { module: &warpm, entry_point: Some("fs"), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format: FORMAT, blend: Some(premul_blend()), write_mask: wgpu::ColorWrites::ALL })] }),
            multiview_mask: None,
            cache: None,
        });

        let blurm = module("blur", include_str!("blur.wgsl"));
        let unfiltered = |binding| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: false }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }, count: None };
        let blur_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("blur"), entries: &[uniform(0, false, 48), unfiltered(1)] });
        let blur_layout = layout(&blur_bgl);
        let blur = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("blur"),
            layout: Some(&blur_layout),
            vertex: wgpu::VertexState { module: &blurm, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            primitive: prim,
            depth_stencil: None,
            multisample,
            fragment: Some(wgpu::FragmentState { module: &blurm, entry_point: Some("fs"), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format: FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })] }),
            multiview_mask: None,
            cache: None,
        });
        Pipelines { fill_bgl, stencil_nz, stencil_eo, cover_nz, cover_eo, direct, blit_bgl, blit, image_bgl, image, warp_bgl, warp, blur_bgl, blur }
    }
}
