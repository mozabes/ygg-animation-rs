//! A host draws a GPU slot: its picture goes between the layers, with the opacity and clip around it.
//! `slot.yggab` is built from `slot.ygga` with ygg-animation's `ygga`. Skipped without a GPU.
use ygg_core::{evaluate, Frame};

#[test]
fn a_gpu_slot_is_painted_by_the_host_in_its_place_in_the_stack() {
    let mut gpu = match ygg_wgpu::Renderer::new() {
        Ok(g) => g,
        Err(e) => return eprintln!("no GPU adapter ({e}); skipping"),
    };
    let anim = ygg_format::decode(include_bytes!("slot.yggab")).unwrap();
    let images = ygg_software::Images::from_animation(&anim);
    let scene = evaluate(&Frame::fitted(&anim, 100, 100), 0.0);

    let empty = gpu.render(&scene, &images);
    assert_eq!(empty.pixel(10, 10).unwrap().red(), 0, "an unpainted slot draws nothing");

    // Fill the whole target with red, whatever the box: the slot's surface is the whole picture.
    gpu.set_slot_painter(Some(Box::new(|draw| {
        assert_eq!((draw.slot.path.as_str(), draw.width, draw.height), ("deck/glow", 100, 100));
        draw.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: draw.target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::RED), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    })));
    let out = gpu.render(&scene, &images);
    let at = |x, y| {
        let p = out.pixel(x, y).unwrap();
        (p.red(), p.green(), p.blue())
    };
    let red = at(10, 10).0;
    assert!((126..=129).contains(&red), "half-opaque red over black, got {red}");
    assert_eq!(at(75, 10), (0, 0, 0), "outside the precomp's clip");
    assert_eq!(at(10, 90), (0, 0, 255), "under the layer above");
}
