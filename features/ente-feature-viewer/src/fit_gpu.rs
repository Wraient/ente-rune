//! wgpu side of the Fit host: a Rune compositor (crates/rune/README.md "Compositor hook" and
//! "Effect slots", Rune 45e2375) that draws the current photo's texture at its `El::effect`
//! slot in painter order, uploads staged decodes and fences GPU settlement on the frame's encoder.
use crate::fit::{FIT_MARK, FitLink, Gpu, drawn_size};
use crate::image_protocol::Extent;
use rune::compose::{Compositor, DeviceKey, Frame};

/// GPU half of a mounted texture: the bind group keeps its view alive.
pub struct Texture {
    _texture: wgpu::Texture,
    bind: wgpu::BindGroup,
}

const SHADER: &str = r"
@group(0) @binding(0) var image: texture_2d<f32>;
@group(0) @binding(1) var smp: sampler;
struct V { @builtin(position) p: vec4f, @location(0) uv: vec2f };
@vertex fn vs(@builtin(vertex_index) i: u32) -> V {
    let uv = vec2f(f32(i & 1u), f32(i >> 1u));
    var o: V;
    o.p = vec4f(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    o.uv = uv;
    return o;
}
fn encode(c: vec3f) -> vec3f {
    return select(1.055 * pow(c, vec3f(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3f(0.0031308));
}
@fragment fn linear(v: V) -> @location(0) vec4f {
    let c = textureSample(image, smp, v.uv);
    return vec4f(c.rgb * c.a, c.a);
}
@fragment fn srgb(v: V) -> @location(0) vec4f {
    let c = textureSample(image, smp, v.uv);
    return vec4f(encode(c.rgb) * c.a, c.a);
}
";

struct Device {
    key: DeviceKey,
    device: wgpu::Device,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    module: wgpu::ShaderModule,
    pipelines: Vec<((wgpu::TextureFormat, bool), wgpu::RenderPipeline)>,
}

impl Device {
    fn new(device: &wgpu::Device, key: DeviceKey) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("viewer-fit"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("viewer-fit"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("viewer-fit"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        Self {
            key,
            device: device.clone(),
            layout,
            sampler,
            module,
            pipelines: Vec::new(),
        }
    }

    fn pipeline(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat, srgb: bool) -> &wgpu::RenderPipeline {
        if let Some(index) = self.pipelines.iter().position(|(key, _)| *key == (format, srgb)) {
            return &self.pipelines[index].1;
        }
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("viewer-fit"),
            bind_group_layouts: &[Some(&self.layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("viewer-fit"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &self.module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &self.module,
                entry_point: Some(if srgb { "srgb" } else { "linear" }),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        self.pipelines.push(((format, srgb), pipeline));
        &self.pipelines[self.pipelines.len() - 1].1
    }
}

struct Port<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    encoder: &'a mut wgpu::CommandEncoder,
    gpu: &'a Device,
}

impl Gpu for Port<'_> {
    type Texture = Texture;

    fn upload(&mut self, image: &ente_media::Rgba) -> Option<Texture> {
        let limit = self.device.limits().max_texture_dimension_2d;
        let expected = (image.width as usize)
            .checked_mul(image.height as usize)?
            .checked_mul(4)?;
        if image.width == 0
            || image.height == 0
            || image.width > limit
            || image.height > limit
            || image.pixels.len() != expected
        {
            return None;
        }
        let size = wgpu::Extent3d {
            width: image.width,
            height: image.height,
            depth_or_array_layers: 1,
        };
        // Allocation and copy errors refuse placement instead of reaching the uncaptured handler.
        let oom = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let invalid = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("viewer-fit"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("viewer-fit"),
            layout: &self.gpu.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.gpu.sampler),
                },
            ],
        });
        // Queued last, so a refusal leaves nothing pending; ordered ahead of this frame's commands.
        self.queue.write_texture(
            texture.as_image_copy(),
            &image.pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * image.width),
                rows_per_image: Some(image.height),
            },
            size,
        );
        let failed = [invalid, oom].map(|scope| {
            let mut pop = std::pin::pin!(scope.pop());
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            // wgpu-core resolves a pop at once (wgpu 30.0.2 backend/wgpu_core.rs:1860).
            matches!(pop.as_mut().poll(&mut cx), std::task::Poll::Ready(Some(_)))
        });
        (!failed.contains(&true)).then_some(Texture {
            _texture: texture,
            bind,
        })
    }

    fn fence(&mut self, done: Box<dyn FnOnce() + Send>) {
        self.encoder.on_submitted_work_done(done);
    }
}

/// Attach with `App::compositor`. Draws Rune's frame unchanged when no Fit slot is laid out.
pub struct FitCompositor {
    link: FitLink<Texture>,
    gpu: Option<Device>,
}

impl FitCompositor {
    pub fn new(link: FitLink<Texture>) -> Self {
        Self { link, gpu: None }
    }
}

impl<S: 'static> Compositor<S> for FitCompositor {
    fn render(&mut self, f: &mut Frame<'_, S>) {
        let key = f.device_key();
        if let Some(old) = self.gpu.take_if(|gpu| gpu.key != key) {
            // New device without release_gpu (compose.rs:53): settle after the old one's work.
            let _ = old.device.poll(wgpu::PollType::wait_indefinitely());
            self.link.borrow_mut().device_lost();
        }
        let gpu = self.gpu.get_or_insert_with(|| Device::new(f.device, key));
        let slot = f.rt.effect_slot(FIT_MARK).map(|slot| (slot.rect, slot.scale));
        let mut host = self.link.borrow_mut();
        if host.wants_frames() {
            // Fires completed fence callbacks without waiting.
            let _ = f.device.poll(wgpu::PollType::Poll);
        }
        let viewport = slot.and_then(|(rect, _)| {
            let (width, height) = (rect[2].round(), rect[3].round());
            (width >= 1.0 && height >= 1.0).then_some(Extent {
                width: width as u32,
                height: height as u32,
            })
        });
        let changed = {
            let mut port = Port {
                device: f.device,
                queue: f.queue,
                encoder: f.encoder,
                gpu,
            };
            host.pump(Some(&mut port), viewport)
        };
        if changed {
            // Asks for a poll so the view rebuilds with the new `FitShow`.
            (host.wake)();
        }
        let shown = host.presented().map(|tex| (tex.native, tex.texture.bind.clone()));
        drop(host);
        let clear = f.rt.clear_color();
        f.ui.set_fade_stops(f.rt.fade_stops());
        f.ui.prepare(f.device, f.queue, &mut f.rt.text.atlas, &f.rt.instances, f.size);
        let device = f.device;
        f.ui.draw_with(f.encoder, f.target, clear, &mut |pass, site| {
            let (Some((native, bind)), Some((rect, scale))) = (&shown, slot) else {
                return;
            };
            if site.mark != FIT_MARK {
                return;
            }
            let (w, h) = drawn_size(*native, (rect[2], rect[3]), scale);
            let x = rect[0] + (rect[2] - w) * 0.5 - site.origin[0];
            let y = rect[1] + (rect[3] - h) * 0.5 - site.origin[1];
            let (tw, th) = (site.size[0] as f32, site.size[1] as f32);
            // wgpu viewports must lie inside the pass; a Fit image always does (it fits its slot).
            if x < 0.0 || y < 0.0 || x + w > tw || y + h > th {
                return;
            }
            pass.set_pipeline(gpu.pipeline(device, site.format, site.srgb_blend));
            pass.set_bind_group(0, bind, &[]);
            pass.set_viewport(x, y, w, h, 0.0, 1.0);
            pass.draw(0..4, 0..1);
        });
    }

    fn release_gpu(&mut self) {
        // Rune already dropped the device: confirmed teardown for every owner on it.
        self.link.borrow_mut().device_lost();
        self.gpu = None;
    }

    /// Only while a texture is shown, so frames without one keep Rune's unchanged-frame skip.
    fn draws_own(&self) -> bool {
        self.link.borrow().presented().is_some()
    }

    fn animating(&self) -> bool {
        self.link.borrow().wants_frames()
    }
}
