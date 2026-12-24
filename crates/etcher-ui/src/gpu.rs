//! Draws the interface into a picture with no window at all.

use crate::app::App;
use eframe::egui::{self, vec2, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, ViewportId};
use egui_wgpu::wgpu;

const FMT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

pub struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: egui_wgpu::Renderer,
    tex: wgpu::Texture,
    pub size: [u32; 2],
    pub adapter: String,
}

impl Gpu {
    pub fn new(size: [u32; 2]) -> Gpu {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).expect("no graphics adapter");
        let info = adapter.get_info();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).expect("a graphics device");
        let renderer = egui_wgpu::Renderer::new(&device, FMT, egui_wgpu::RendererOptions::default());
        let tex = target(&device, size);
        Gpu { device, queue, renderer, tex, size, adapter: format!("{} ({:?})", info.name, info.backend) }
    }

    pub fn resize(&mut self, size: [u32; 2]) {
        if size != self.size {
            self.tex = target(&self.device, size);
            self.size = size;
        }
    }

    pub fn render(&mut self, ctx: &egui::Context, out: egui::FullOutput) {
        for (id, deltas) in &out.textures_delta.set {
            for d in deltas.iter() {
                self.renderer.update_texture(&self.device, &self.queue, *id, d);
            }
        }
        let ppp = out.pixels_per_point;
        let jobs = ctx.tessellate(out.shapes, ppp);
        let sd = egui_wgpu::ScreenDescriptor { size_in_pixels: self.size, pixels_per_point: ppp };
        let mut enc = self.device.create_command_encoder(&Default::default());
        let extra = self.renderer.update_buffers(&self.device, &self.queue, &mut enc, &jobs, &sd);
        let view = self.tex.create_view(&Default::default());
        {
            let mut pass = enc
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("interface"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                        depth_slice: None,
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            self.renderer.render(&mut pass, &jobs, &sd);
        }
        self.queue.submit(extra.into_iter().chain([enc.finish()]));
        let _ = self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
        for id in &out.textures_delta.free {
            self.renderer.free_texture(id);
        }
    }

    pub fn pixels(&self) -> Vec<u8> {
        let [w, h] = self.size;
        let row = (w * 4).div_ceil(256) * 256;
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (row * h) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &self.tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.queue.submit([enc.finish()]);
        buf.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        let _ = self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
        let data = buf.slice(..).get_mapped_range().unwrap();
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            let s = (y * row) as usize;
            out.extend(data[s..s + (w * 4) as usize].chunks_exact(4).flat_map(|p| [p[0], p[1], p[2], 255]));
        }
        out
    }

    pub fn save(&self, path: &std::path::Path) -> std::io::Result<()> {
        let mut e = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(path)?), self.size[0], self.size[1]);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        let mut w = e.write_header()?;
        w.write_image_data(&self.pixels())?;
        Ok(())
    }
}

fn target(device: &wgpu::Device, size: [u32; 2]) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("picture"),
        size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FMT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

/// The app with a made-up window, pointer and clock. Used by tests, pictures and timing.
pub struct Stage {
    pub ctx: egui::Context,
    pub app: App,
    pub size: egui::Vec2,
    pub ppp: f32,
    pub t: f64,
    pub events: Vec<Event>,
    pub mods: Modifiers,
    told: Modifiers,
    /// Seconds until egui wants another frame; infinite when it is content.
    pub next: f64,
    /// Letters and pictures from frames nobody drew, handed over with the next one.
    lost: egui::TexturesDelta,
}

impl Drop for Stage {
    fn drop(&mut self) {
        self.lost.clear();
    }
}

impl Stage {
    pub fn new(app: App, w: f32, h: f32) -> Stage {
        let ctx = egui::Context::default();
        app.prepare(&ctx);
        Stage { ctx, app, size: vec2(w, h), ppp: 1.0, t: 0.0, events: vec![], mods: Modifiers::NONE, told: Modifiers::NONE, next: 0.0, lost: Default::default() }
    }

    pub fn step(&mut self, dt: f64) -> egui::FullOutput {
        let mut out = self.frame(dt);
        let mut all = std::mem::take(&mut self.lost);
        all.append(std::mem::take(&mut out.textures_delta));
        out.textures_delta = all;
        out
    }

    /// A frame nobody sees; its letters and pictures go out with the next drawn one.
    pub fn skip(&mut self, dt: f64) {
        let out = self.frame(dt);
        self.lost.append(out.textures_delta);
    }

    fn frame(&mut self, dt: f64) -> egui::FullOutput {
        self.t += dt;
        // Any event at all makes egui draw again, so keys held are only told when they change.
        if self.mods != self.told {
            self.told = self.mods;
            self.events.insert(0, Event::ModifiersChanged(self.mods));
        }
        let mut raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.t),
            predicted_dt: dt as f32,
            events: std::mem::take(&mut self.events),
            focused: true,
            ..Default::default()
        };
        raw.viewports.entry(ViewportId::ROOT).or_default().native_pixels_per_point = Some(self.ppp);
        let app = &mut self.app;
        let out = self.ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        let d = out.viewport_output.get(&ViewportId::ROOT).map(|v| v.repaint_delay).unwrap_or(std::time::Duration::MAX);
        self.next = if d == std::time::Duration::MAX { f64::INFINITY } else { d.as_secs_f64() };
        out
    }

    /// Runs frames until animations have finished.
    pub fn settle(&mut self) {
        for _ in 0..24 {
            self.skip(1.0 / 30.0);
        }
    }

    pub fn hover(&mut self, p: Pos2) {
        self.events.push(Event::PointerMoved(p));
        self.skip(1.0 / 60.0);
    }

    fn button(&mut self, p: Pos2, button: PointerButton, pressed: bool) {
        self.events.push(Event::PointerButton { pos: p, button, pressed, modifiers: self.mods });
        self.skip(1.0 / 60.0);
    }

    pub fn click(&mut self, p: Pos2) {
        self.hover(p);
        self.button(p, PointerButton::Primary, true);
        self.button(p, PointerButton::Primary, false);
        self.skip(1.0 / 60.0);
        self.t += 0.6;
    }

    pub fn right_click(&mut self, p: Pos2) {
        self.hover(p);
        self.button(p, PointerButton::Secondary, true);
        self.button(p, PointerButton::Secondary, false);
        self.skip(1.0 / 60.0);
        self.t += 0.6;
    }

    pub fn double_click(&mut self, p: Pos2) {
        self.hover(p);
        for on in [true, false, true, false] {
            self.button(p, PointerButton::Primary, on);
        }
        self.skip(1.0 / 60.0);
        self.t += 0.6;
    }

    /// Presses at `a`, moves to `b` in steps, and lets go unless told to hold.
    pub fn drag(&mut self, a: Pos2, b: Pos2, hold: bool) {
        self.hover(a);
        self.button(a, PointerButton::Primary, true);
        for i in 1..=8 {
            self.hover(a + (b - a) * (i as f32 / 8.0));
        }
        if !hold {
            self.button(b, PointerButton::Primary, false);
            self.skip(1.0 / 60.0);
        }
        self.t += 0.6;
    }

    pub fn key(&mut self, key: egui::Key, mods: Modifiers) {
        self.mods = mods;
        for pressed in [true, false] {
            self.events.push(Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: mods });
            self.skip(1.0 / 60.0);
        }
        self.mods = Modifiers::NONE;
        self.skip(1.0 / 60.0);
    }

    pub fn type_text(&mut self, s: &str) {
        self.events.push(Event::Text(s.into()));
        self.skip(1.0 / 60.0);
    }
}
