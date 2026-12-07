//! The browser build: a `.yggab` (or `.yggabz`) drawn on a canvas by the same evaluator and GPU
//! renderer as the native build, with WebGPU. Playback timing is left to the page.
#![cfg(target_arch = "wasm32")]

use wasm_bindgen::prelude::*;
use web_sys::HtmlCanvasElement;
use ygg_core::{evaluate, Frame};
use ygg_software::Images;
use ygg_wgpu::Renderer;

#[wasm_bindgen]
pub struct YggPlayer {
    canvas: HtmlCanvasElement,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    renderer: Renderer,
    anim: ygg_format::AnimationT,
    images: Images,
}

fn error(e: impl std::fmt::Display) -> JsValue {
    js_sys::Error::new(&e.to_string()).into()
}

#[wasm_bindgen]
impl YggPlayer {
    /// Decode `bytes` and set up WebGPU on `canvas`. Rejects if the browser has no WebGPU.
    pub async fn create(canvas: HtmlCanvasElement, bytes: Vec<u8>) -> Result<YggPlayer, JsValue> {
        console_error_panic_hook::set_once();
        let anim = ygg_format::decode(&bytes).map_err(|e| error(format!("not a readable .yggab: {e:?}")))?;
        let images = Images::from_animation(&anim);
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor { backends: wgpu::Backends::BROWSER_WEBGPU, ..wgpu::InstanceDescriptor::new_without_display_handle() });
        let surface = instance.create_surface(wgpu::SurfaceTarget::Canvas(canvas.clone())).map_err(error)?;
        let (renderer, adapter) = Renderer::request(&instance, Some(&surface)).await.map_err(error)?;
        let caps = surface.get_capabilities(&adapter);
        // A non-sRGB format: the renderer's colours are already encoded, like canvas 2D's.
        let format = *caps.formats.iter().find(|f| f.remove_srgb_suffix() == **f).ok_or_else(|| error("no usable canvas format"))?;
        let mut config = surface.get_default_config(&adapter, canvas.width().max(1), canvas.height().max(1)).ok_or_else(|| error("the canvas cannot be configured"))?;
        config.format = format;
        if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::PreMultiplied) {
            config.alpha_mode = wgpu::CompositeAlphaMode::PreMultiplied;
        }
        surface.configure(renderer.device(), &config);
        Ok(YggPlayer { canvas, surface, config, renderer, anim, images })
    }

    #[wasm_bindgen(getter)]
    pub fn width(&self) -> f64 {
        self.anim.width as f64
    }

    #[wasm_bindgen(getter)]
    pub fn height(&self) -> f64 {
        self.anim.height as f64
    }

    #[wasm_bindgen(getter, js_name = frameRate)]
    pub fn frame_rate(&self) -> f64 {
        self.anim.frame_rate as f64
    }

    #[wasm_bindgen(getter, js_name = inPoint)]
    pub fn in_point(&self) -> f64 {
        self.anim.in_point as f64
    }

    #[wasm_bindgen(getter, js_name = outPoint)]
    pub fn out_point(&self) -> f64 {
        self.anim.out_point as f64
    }

    /// Draw `frame`, fitted into the canvas's backing store (`canvas.width` x `canvas.height`).
    pub fn render(&mut self, frame: f64) -> Result<(), JsValue> {
        let (w, h) = (self.canvas.width().max(1), self.canvas.height().max(1));
        if (w, h) != (self.config.width, self.config.height) {
            (self.config.width, self.config.height) = (w, h);
            self.surface.configure(self.renderer.device(), &self.config);
        }
        let texture = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            other => return Err(error(format!("no canvas texture: {other:?}"))),
        };
        let scene = evaluate(&Frame::fitted(&self.anim, w, h), frame);
        let view = texture.texture.create_view(&Default::default());
        self.renderer.present(&scene, &self.images, &view, self.config.format);
        self.renderer.queue().present(texture);
        Ok(())
    }

    /// Resolves when the GPU has finished everything submitted so far (for timing).
    pub fn finished(&self) -> js_sys::Promise {
        let queue = self.renderer.queue().clone();
        js_sys::Promise::new(&mut |resolve, _| {
            queue.on_submitted_work_done(move || {
                let _ = resolve.call0(&JsValue::NULL);
            });
        })
    }
}
