//! TerminX GPU renderer: wgpu + a shelf-packed glyph atlas.
//!
//! One frame = two instanced draws (background rects, then glyphs), so a
//! full screen of cells costs exactly two draw calls. Instance buffers are
//! reused across frames and only re-uploaded when content changes.

mod atlas;
mod theme;

use std::sync::Arc;

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::{Dimensions, Indexed};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::Term;
use alacritty_terminal::vte::ansi::CursorShape;
use atlas::Atlas;
use bytemuck::{Pod, Zeroable};
use fontdue::{Font, FontSettings};
use terminx_config::Config;
use theme::Theme;
use winit::window::Window;

pub use theme::Theme as ResolvedTheme;

/// Cell geometry derived from the loaded font.
#[derive(Debug, Clone, Copy)]
pub struct CellMetrics {
    pub cell_w: u32,
    pub cell_h: u32,
    /// Distance from the cell's top edge to the text baseline.
    pub baseline: i32,
}

#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error("surface timeout")]
    Timeout,
    #[error("surface outdated")]
    Outdated,
    #[error("surface lost")]
    Lost,
    #[error("surface occluded")]
    Occluded,
    #[error("surface validation: {0}")]
    Validation(String),
}

/// Per-instance background rectangle.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BgInst {
    pos: [f32; 2],
    size: [f32; 2],
    color: [f32; 4],
}

/// Per-instance glyph quad.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GlyphInst {
    pos: [f32; 2],
    size: [f32; 2],
    uv: [f32; 4],
    color: [f32; 4],
}

const SHADER: &str = r#"
struct Uniforms {
    viewport: vec2<f32>,
    _pad: vec2<f32>,
};
@group(0) @binding(0) var<uniform> uni: Uniforms;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) uv: vec2<f32>,
};

fn ndc(p: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(
        p.x / uni.viewport.x * 2.0 - 1.0,
        1.0 - p.y / uni.viewport.y * 2.0,
    );
}

fn corner(vi: u32) -> vec2<f32> {
    var corners = array<vec2<f32>, 4>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 1.0),
    );
    return corners[vi];
}

@vertex
fn vs_bg(
    @builtin(vertex_index) vi: u32,
    @location(0) pos: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) color: vec4<f32>,
) -> VsOut {
    let c = corner(vi);
    var out: VsOut;
    out.pos = vec4<f32>(ndc(pos + c * size), 0.0, 1.0);
    out.color = color;
    out.uv = vec2<f32>(0.0, 0.0);
    return out;
}

@fragment
fn fs_bg(in: VsOut) -> @location(0) vec4<f32> {
    return in.color;
}

@vertex
fn vs_glyph(
    @builtin(vertex_index) vi: u32,
    @location(0) pos: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) uv_rect: vec4<f32>,
    @location(3) color: vec4<f32>,
) -> VsOut {
    let c = corner(vi);
    var out: VsOut;
    out.pos = vec4<f32>(ndc(pos + c * size), 0.0, 1.0);
    out.color = color;
    // `uv_rect` is (u0, v0, u1, v1); the far corner must be turned into a
    // size before it can be scaled by the corner vector.
    let uv_size = uv_rect.zw - uv_rect.xy;
    out.uv = uv_rect.xy + c * uv_size;
    return out;
}

@group(1) @binding(0) var atlas_tex: texture_2d<f32>;
@group(1) @binding(1) var atlas_smp: sampler;

@fragment
fn fs_glyph(in: VsOut) -> @location(0) vec4<f32> {
    let coverage = textureSample(atlas_tex, atlas_smp, in.uv).r;
    let a = coverage * in.color.a;
    // Premultiplied alpha output.
    return vec4<f32>(in.color.rgb * a, a);
}
"#;

pub struct Renderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,

    bg_pipeline: wgpu::RenderPipeline,
    glyph_pipeline: wgpu::RenderPipeline,
    uniform_buf: wgpu::Buffer,
    uniform_bg: wgpu::BindGroup,
    glyph_bg: wgpu::BindGroup,

    bg_buf: wgpu::Buffer,
    glyph_buf: wgpu::Buffer,
    bg_cap: usize,
    glyph_cap: usize,

    bg_scratch: Vec<BgInst>,
    glyph_scratch: Vec<GlyphInst>,

    atlas: Atlas,
    font: Font,
    font_px: f32,
    theme: Theme,
    pub metrics: CellMetrics,
}

impl Renderer {
    pub fn new(window: Arc<Window>, cfg: &Config) -> anyhow::Result<Self> {
        // --- Font & metrics -------------------------------------------
        let font = load_font(cfg)?;
        let font_px = cfg.font.size;
        let line = font
            .horizontal_line_metrics(font_px)
            .ok_or_else(|| anyhow::anyhow!("font has no horizontal line metrics"))?;
        let cell_w = font.metrics('M', font_px).advance_width.ceil().max(1.0) as u32;
        let natural = (line.ascent - line.descent).max(1.0);
        let cell_h = (natural * cfg.font.line_height).round().max(1.0) as u32;
        let half_leading = (cell_h as f32 - natural) * 0.5;
        let baseline = (half_leading + line.ascent).round() as i32;
        let metrics = CellMetrics { cell_w, cell_h, baseline };

        // --- wgpu init -------------------------------------------------
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance.create_surface(window.clone())?;
        let adapter = pollster::block_on(instance.request_adapter(
            &wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                force_fallback_adapter: false,
                compatible_surface: Some(&surface),
                ..Default::default()
            },
        ))
        .map_err(|err| anyhow::anyhow!("no suitable GPU adapter: {err}"))?;

        let (device, queue) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor { label: Some("terminx"), ..Default::default() },
        ))
        .map_err(|err| anyhow::anyhow!("GPU device request failed: {err}"))?;

        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .ok_or_else(|| anyhow::anyhow!("surface supports no configurations"))?;
        // Latency-first: 1 frame in flight; vsync via AutoVsync fallbacks.
        config.desired_maximum_frame_latency = 1;
        config.present_mode = wgpu::PresentMode::AutoVsync;
        surface.configure(&device, &config);

        // --- Pipelines -------------------------------------------------
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("terminx-shader"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(SHADER)),
        });

        let uniform_bg_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("uniforms"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                }],
            });

        let glyph_bg_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("glyph-atlas"),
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

        let bg_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("bg-layout"),
            bind_group_layouts: &[Some(&uniform_bg_layout)],
            immediate_size: 0,
        });
        let glyph_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("glyph-layout"),
            bind_group_layouts: &[Some(&uniform_bg_layout), Some(&glyph_bg_layout)],
            immediate_size: 0,
        });

        let color_target = [Some(wgpu::ColorTargetState {
            format: config.format,
            blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            write_mask: wgpu::ColorWrites::ALL,
        })];

        let bg_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("bg-pipeline"),
            layout: Some(&bg_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_bg"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<BgInst>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &[
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x2,
                            offset: 0,
                            shader_location: 0,
                        },
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x2,
                            offset: 8,
                            shader_location: 1,
                        },
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x4,
                            offset: 16,
                            shader_location: 2,
                        },
                    ],
                })],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_bg"),
                compilation_options: Default::default(),
                targets: &color_target,
            }),
            multiview_mask: None,
            cache: None,
        });

        let glyph_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("glyph-pipeline"),
            layout: Some(&glyph_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_glyph"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<GlyphInst>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &[
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x2,
                            offset: 0,
                            shader_location: 0,
                        },
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x2,
                            offset: 8,
                            shader_location: 1,
                        },
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x4,
                            offset: 16,
                            shader_location: 2,
                        },
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x4,
                            offset: 32,
                            shader_location: 3,
                        },
                    ],
                })],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_glyph"),
                compilation_options: Default::default(),
                targets: &color_target,
            }),
            multiview_mask: None,
            cache: None,
        });

        // --- Resources -------------------------------------------------
        let atlas = Atlas::new(&device, 2048);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("atlas-sampler"),
            ..Default::default()
        });
        let glyph_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("glyph-bg"),
            layout: &glyph_bg_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&atlas.view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });

        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("uniforms"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let uniform_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("uniform-bg"),
            layout: &uniform_bg_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &uniform_buf,
                    offset: 0,
                    size: None,
                }),
            }],
        });
        queue.write_buffer(
            &uniform_buf,
            0,
            bytemuck::cast_slice(&[config.width as f32, config.height as f32, 0.0f32, 0.0]),
        );

        let bg_cap = 8192;
        let glyph_cap = 8192;
        let bg_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("bg-instances"),
            size: (bg_cap * std::mem::size_of::<BgInst>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let glyph_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("glyph-instances"),
            size: (glyph_cap * std::mem::size_of::<GlyphInst>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Ok(Self {
            surface,
            device,
            queue,
            config,
            bg_pipeline,
            glyph_pipeline,
            uniform_buf,
            uniform_bg,
            glyph_bg,
            bg_buf,
            glyph_buf,
            bg_cap,
            glyph_cap,
            bg_scratch: Vec::with_capacity(16 * 1024),
            glyph_scratch: Vec::with_capacity(16 * 1024),
            atlas,
            font,
            font_px,
            theme: Theme::from_section(&cfg.theme),
            metrics,
        })
    }

    pub fn metrics(&self) -> CellMetrics {
        self.metrics
    }

    /// Resize the swapchain; no-op for zero-sized (minimized) windows.
    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        if self.config.width == width && self.config.height == height {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
        self.queue.write_buffer(
            &self.uniform_buf,
            0,
            bytemuck::cast_slice(&[width as f32, height as f32, 0.0f32, 0.0]),
        );
    }

    /// Force a swapchain reconfigure (after `Lost`/`Outdated`).
    pub fn reconfigure(&mut self) {
        self.surface.configure(&self.device, &self.config);
    }

    /// Draw one frame of the terminal grid.
    pub fn render<T: EventListener>(&mut self, term: &Term<T>) -> Result<(), RenderError> {
        let rc = term.renderable_content();
        let (display_iter, cursor, display_offset, colors, _mode, _selection) = (
            rc.display_iter,
            rc.cursor,
            rc.display_offset,
            rc.colors,
            rc.mode,
            rc.selection,
        );

        self.bg_scratch.clear();
        self.glyph_scratch.clear();

        let theme = self.theme.clone();
        let cw = self.metrics.cell_w as f32;
        let chh = self.metrics.cell_h as f32;
        let baseline = self.metrics.baseline as f32;
        let rows = term.grid().screen_lines() as i32;

        let cursor_row = cursor.point.line.0 + display_offset as i32;
        let cursor_col = cursor.point.column.0 as i32;
        let cursor_visible = cursor.shape != CursorShape::Hidden
            && (0..rows).contains(&cursor_row);

        for Indexed { point, cell } in display_iter {
            let row = point.line.0 + display_offset as i32;
            if row < 0 || row >= rows {
                continue;
            }
            let col = point.column.0 as i32;
            let x0 = col as f32 * cw;
            let y0 = row as f32 * chh;
            let flags = cell.flags;
            let wide = flags.contains(Flags::WIDE_CHAR);
            let cell_w = if wide { cw * 2.0 } else { cw };

            let mut fg = theme::resolve(colors, &theme, cell.fg);
            let mut bg = theme::resolve(colors, &theme, cell.bg);
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if flags.contains(Flags::DIM) {
                fg = theme::scale(fg, 0.66);
            }

            let is_cursor = cursor_visible && point.line.0 == cursor.point.line.0
                && point.column == cursor.point.column;
            let cursor_block = is_cursor && cursor.shape == CursorShape::Block;

            // Background (skip cells on the default background: the clear
            // color already covers them).
            if bg != theme.background || cursor_block {
                let color = if cursor_block { theme.cursor } else { bg };
                self.bg_scratch.push(BgInst {
                    pos: [x0, y0],
                    size: [cell_w, chh],
                    color: [color[0], color[1], color[2], 1.0],
                });
            }

            // Underline / strikethrough decorations.
            if flags.intersects(Flags::UNDERLINE | Flags::DOUBLE_UNDERLINE | Flags::UNDERCURL) {
                let color = cell
                    .underline_color()
                    .map(|c| theme::resolve(colors, &theme, c))
                    .unwrap_or(fg);
                self.bg_scratch.push(BgInst {
                    pos: [x0, y0 + chh - 2.0],
                    size: [cell_w, 1.0],
                    color: [color[0], color[1], color[2], 1.0],
                });
                if flags.contains(Flags::DOUBLE_UNDERLINE) {
                    self.bg_scratch.push(BgInst {
                        pos: [x0, y0 + chh - 4.0],
                        size: [cell_w, 1.0],
                        color: [color[0], color[1], color[2], 1.0],
                    });
                }
            }
            if flags.contains(Flags::STRIKEOUT) {
                self.bg_scratch.push(BgInst {
                    pos: [x0, y0 + chh * 0.5],
                    size: [cell_w, 1.0],
                    color: [fg[0], fg[1], fg[2], 1.0],
                });
            }

            // Glyph.
            if cell.c != ' ' && !flags.contains(Flags::WIDE_CHAR_SPACER) {
                let glyph_color = if cursor_block { theme.cursor_text } else { fg };
                let Some(glyph) =
                    self.atlas.get(&self.queue, &self.font, self.font_px, cell.c)
                else {
                    continue;
                };
                if glyph.w > 0.0 && glyph.h > 0.0 {
                    let gw = if wide { cw * 2.0 } else { glyph.w };
                    let gx = x0 + glyph.xmin;
                    let gy = y0 + baseline - glyph.ymin - glyph.h;
                    let inst = |x: f32| GlyphInst {
                        pos: [x, gy],
                        size: [gw, glyph.h],
                        uv: glyph.uv,
                        color: [
                            glyph_color[0],
                            glyph_color[1],
                            glyph_color[2],
                            1.0,
                        ],
                    };
                    self.glyph_scratch.push(inst(gx));
                    // Faux bold for fonts without a bold face.
                    if flags.contains(Flags::BOLD) {
                        self.glyph_scratch.push(inst(gx + 1.0));
                    }
                }
            }
        }

        // Cursor overlay (drawn after cell backgrounds, before glyphs).
        if cursor_visible {
            let x0 = cursor_col as f32 * cw;
            let y0 = cursor_row as f32 * chh;
            let shape = match cursor.shape {
                CursorShape::Block => Some(([x0, y0], [cw, chh])),
                CursorShape::Underline => Some(([x0, y0 + chh - 2.0], [cw, 2.0])),
                CursorShape::Beam => Some(([x0, y0], [2.0, chh])),
                CursorShape::HollowBlock => Some(([x0, y0], [cw, chh])),
                CursorShape::Hidden => None,
            };
            if let Some((pos, size)) = shape {
                self.bg_scratch.push(BgInst {
                    pos,
                    size,
                    color: [theme.cursor[0], theme.cursor[1], theme.cursor[2], 1.0],
                });
            }
        }

        self.upload_instances();
        self.draw()
    }

    fn upload_instances(&mut self) {
        let bg_bytes = self.bg_scratch.len() * std::mem::size_of::<BgInst>();
        if bg_bytes > self.bg_cap * std::mem::size_of::<BgInst>() {
            let new_cap = (self.bg_cap * 2).max(self.bg_scratch.len().next_power_of_two());
            self.bg_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("bg-instances"),
                size: (new_cap * std::mem::size_of::<BgInst>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.bg_cap = new_cap;
        }
        if !self.bg_scratch.is_empty() {
            self.queue
                .write_buffer(&self.bg_buf, 0, bytemuck::cast_slice(&self.bg_scratch));
        }

        let glyph_bytes = self.glyph_scratch.len() * std::mem::size_of::<GlyphInst>();
        if glyph_bytes > self.glyph_cap * std::mem::size_of::<GlyphInst>() {
            let new_cap =
                (self.glyph_cap * 2).max(self.glyph_scratch.len().next_power_of_two());
            self.glyph_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("glyph-instances"),
                size: (new_cap * std::mem::size_of::<GlyphInst>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.glyph_cap = new_cap;
        }
        if !self.glyph_scratch.is_empty() {
            self.queue.write_buffer(
                &self.glyph_buf,
                0,
                bytemuck::cast_slice(&self.glyph_scratch),
            );
        }
    }

    fn draw(&self) -> Result<(), RenderError> {
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t)
            | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            wgpu::CurrentSurfaceTexture::Timeout => return Err(RenderError::Timeout),
            wgpu::CurrentSurfaceTexture::Outdated => return Err(RenderError::Outdated),
            wgpu::CurrentSurfaceTexture::Lost => return Err(RenderError::Lost),
            wgpu::CurrentSurfaceTexture::Occluded => return Err(RenderError::Occluded),
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err(RenderError::Validation("validation error".into()))
            }
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bg_count = self.bg_scratch.len() as u32;
        let glyph_count = self.glyph_scratch.len() as u32;

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("terminx-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: self.theme.background[0] as f64,
                            g: self.theme.background[1] as f64,
                            b: self.theme.background[2] as f64,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            pass.set_bind_group(0, &self.uniform_bg, &[]);
            if bg_count > 0 {
                pass.set_pipeline(&self.bg_pipeline);
                pass.set_vertex_buffer(0, self.bg_buf.slice(..));
                pass.draw(0..4, 0..bg_count);
            }
            if glyph_count > 0 {
                pass.set_pipeline(&self.glyph_pipeline);
                pass.set_bind_group(1, &self.glyph_bg, &[]);
                pass.set_vertex_buffer(0, self.glyph_buf.slice(..));
                pass.draw(0..4, 0..glyph_count);
            }
        }
        self.queue.submit(Some(encoder.finish()));
        self.queue.present(frame);
        Ok(())
    }
}

/// Locate a monospace font: config path first, then well-known system paths.
fn load_font(cfg: &Config) -> anyhow::Result<Font> {
    let mut candidates: Vec<String> = Vec::new();
    if let Some(path) = &cfg.font.path {
        candidates.push(path.clone());
    }
    candidates.extend(system_fonts().iter().map(|s| s.to_string()));

    for path in &candidates {
        let Ok(bytes) = std::fs::read(path) else { continue };
        match Font::from_bytes(bytes, FontSettings::default()) {
            Ok(font) => {
                log::info!("terminx: loaded font {path}");
                return Ok(font);
            }
            Err(err) => log::warn!("terminx: cannot parse font {path}: {err}"),
        }
    }
    Err(anyhow::anyhow!(
        "no usable monospace font found (tried {} paths); set font.path in {}",
        candidates.len(),
        Config::config_path().display()
    ))
}

#[cfg(target_os = "linux")]
fn system_fonts() -> &'static [&'static str] {
    &[
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSansMono-Regular.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansMono-Regular.ttf",
        "/usr/share/fonts/truetype/jetbrainsmono/JetBrainsMono-Regular.ttf",
        "/usr/share/fonts/truetype/ubuntu/UbuntuMono-R.ttf",
        "/usr/share/fonts/truetype/fira-code/FiraCode-Regular.ttf",
        "/usr/share/fonts/truetype/hack/Hack-Regular.ttf",
        "/usr/share/fonts/truetype/source-code-pro/SourceCodePro-Regular.ttf",
        "/usr/share/fonts/truetype/inconsolata/Inconsolata-Regular.ttf",
    ]
}

#[cfg(target_os = "windows")]
fn system_fonts() -> &'static [&'static str] {
    &[
        "C:\\Windows\\Fonts\\consola.ttf",
        "C:\\Windows\\Fonts\\cour.ttf",
        "C:\\Windows\\Fonts\\CascadiaMono.ttf",
        "C:\\Windows\\Fonts\\UbuntuMono-R.ttf",
    ]
}

#[cfg(target_os = "macos")]
fn system_fonts() -> &'static [&'static str] {
    &[
        "/System/Library/Fonts/Menlo.ttc",
        "/Library/Fonts/SF-Mono-Regular.otf",
        "/System/Library/Fonts/Supplemental/Courier New.ttf",
    ]
}
