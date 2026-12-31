//! GPU glyph atlas: shelf-packed, single-channel (R8) coverage texture with
//! a CPU-side mirror for uploads. Glyphs are rasterized on demand with
//! fontdue and cached per character.

use std::collections::HashMap;

use fontdue::Font;

#[derive(Debug, Clone, Copy)]
pub struct Glyph {
    /// UV rect: (u0, v0, u1, v1) in atlas space.
    pub uv: [f32; 4],
    /// Bitmap size in pixels.
    pub w: f32,
    pub h: f32,
    /// Pixel offset from the cell's left edge to the bitmap's left edge.
    pub xmin: f32,
    /// Pixel offset from the baseline to the bitmap's bottom edge
    /// (negative when the glyph dips below the baseline).
    pub ymin: f32,
    /// Horizontal advance in pixels.
    pub advance: f32,
}

pub struct Atlas {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    size: u32,
    /// CPU mirror of the atlas (R8).
    pixels: Vec<u8>,
    glyphs: HashMap<char, Glyph>,
    // Shelf allocator state.
    shelf_x: u32,
    shelf_y: u32,
    shelf_h: u32,
}

const PAD: u32 = 1;

impl Atlas {
    pub fn new(device: &wgpu::Device, size: u32) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("terminx-glyph-atlas"),
            size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            texture_binding_view_dimension: None,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Self {
            texture,
            view,
            size,
            pixels: vec![0; (size * size) as usize],
            glyphs: HashMap::with_capacity(1024),
            shelf_x: 0,
            shelf_y: 0,
            shelf_h: 0,
        }
    }

    /// Fetch (rasterizing if needed) the glyph for `ch` at `px` size.
    pub fn get(
        &mut self,
        queue: &wgpu::Queue,
        font: &Font,
        px: f32,
        ch: char,
    ) -> Option<Glyph> {
        if let Some(g) = self.glyphs.get(&ch) {
            return Some(*g);
        }
        // Fall back to '?' for missing glyphs (but never recurse on '?').
        let (mut metrics, mut bitmap) = font.rasterize(ch, px);
        if metrics.width == 0 && metrics.height == 0 && ch != '?' {
            let (m, b) = font.rasterize('?', px);
            metrics = m;
            bitmap = b;
        }
        if metrics.width == 0 || metrics.height == 0 {
            // Zero-advance glyph (combining mark, space): cache an empty box.
            let glyph = Glyph {
                uv: [0.0, 0.0, 0.0, 0.0],
                w: 0.0,
                h: 0.0,
                xmin: 0.0,
                ymin: 0.0,
                advance: metrics.advance_width,
            };
            self.glyphs.insert(ch, glyph);
            return Some(glyph);
        }

        let gw = metrics.width as u32 + PAD * 2;
        let gh = metrics.height as u32 + PAD * 2;
        let (x, y) = self.alloc(gw, gh)?;

        // Blit into the CPU mirror (1px padding kept transparent).
        for row in 0..metrics.height {
            let src = row * metrics.width;
            let dst = ((y + PAD + row as u32) * self.size + x + PAD) as usize;
            self.pixels[dst..dst + metrics.width]
                .copy_from_slice(&bitmap[src..src + metrics.width]);
        }

        let s = self.size as f32;
        let glyph = Glyph {
            uv: [
                (x + PAD) as f32 / s,
                (y + PAD) as f32 / s,
                (x + PAD + metrics.width as u32) as f32 / s,
                (y + PAD + metrics.height as u32) as f32 / s,
            ],
            w: metrics.width as f32,
            h: metrics.height as f32,
            xmin: metrics.xmin as f32,
            ymin: metrics.ymin as f32,
            advance: metrics.advance_width,
        };

        // Upload just this glyph's rect (R8 → block size 1, no 256 alignment
        // requirement for Queue::write_texture).
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            &bitmap,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(metrics.width as u32),
                rows_per_image: Some(metrics.height as u32),
            },
            wgpu::Extent3d {
                width: metrics.width as u32,
                height: metrics.height as u32,
                depth_or_array_layers: 1,
            },
        );

        self.glyphs.insert(ch, glyph);
        Some(glyph)
    }

    /// Shelf-pack a `w x h` block; resets the atlas when full.
    fn alloc(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        if w > self.size || h > self.size {
            return None;
        }
        if self.shelf_x + w > self.size {
            // New shelf below the current one.
            self.shelf_y += self.shelf_h;
            self.shelf_x = 0;
            self.shelf_h = 0;
        }
        if self.shelf_y + h > self.size {
            // Atlas full: wipe and start over (rare; glyphs re-rasterize).
            log::debug!("terminx: glyph atlas full, recycling");
            self.pixels.fill(0);
            self.glyphs.clear();
            self.shelf_x = 0;
            self.shelf_y = 0;
            self.shelf_h = 0;
            if h > self.size {
                return None;
            }
        }
        let pos = (self.shelf_x, self.shelf_y);
        self.shelf_x += w;
        self.shelf_h = self.shelf_h.max(h);
        Some(pos)
    }
}
