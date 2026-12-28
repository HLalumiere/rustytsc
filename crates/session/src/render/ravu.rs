//! RAVU (`ravu/`, under a licence of its own): a filter whose weights were trained on
//! pictures, chosen for each pixel by the direction and the strength of the edges about it.
//! It draws a RemoteApp window at the size it is enlarged to into a picture of its own,
//! which the window's program then sharpens and shows ([`super::FILTERS`], way 3).

use glow::HasContext;

use super::{program, Rect, VERTEX};

/// The names RAVU's shader has from mpv, over what our programs have: a texture of BGRA
/// bytes uploaded as RGBA, of which nothing outside `bounds` (its first and last texels
/// that belong to the picture) is read.
const HEAD: &str = "#version 300 es
precision highp float;
precision highp sampler2D;
in vec2 uv;
uniform sampler2D tex;
uniform sampler2D ravu_zoom_lut3;
uniform sampler2D ravu_zoom_lut3_ar;
uniform vec2 texels;
uniform vec4 bounds;
out vec4 color;
#define HOOKED_pos uv
#define HOOKED_size texels
#define HOOKED_pt (1.0 / texels)
#define HOOKED_tex(p) texture(tex, clamp((p) * texels, bounds.xy + 0.5, bounds.zw + 0.5) / texels).bgra
";
const BODY: &str = include_str!("ravu/ravu-zoom-ar-r3-rgb.glsl");
const TAIL: &str = "
void main() { color = vec4(hook().bgr, 1.0); }
";

/// RAVU's tables: the name, the width (all are [`ROWS`] high) and the numbers.
const TABLES: [(&str, i32, &[u8]); 2] = [
    ("ravu_zoom_lut3", 45, include_bytes!("ravu/ravu_zoom_lut3.bin")),
    ("ravu_zoom_lut3_ar", 18, include_bytes!("ravu/ravu_zoom_lut3_ar.bin")),
];
const ROWS: i32 = 2592;

pub struct Ravu {
    program: glow::Program,
    /// `src`, `texels` and `bounds`.
    locs: [Option<glow::UniformLocation>; 3],
    tables: [glow::Texture; 2],
    /// The enlarged picture, its size, and the framebuffer that draws into it.
    pub picture: glow::Texture,
    size: (i32, i32),
    framebuffer: glow::Framebuffer,
}

impl Ravu {
    pub unsafe fn new(gl: &glow::Context) -> Result<Self, String> {
        let program = program(gl, VERTEX, &format!("{HEAD}{BODY}{TAIL}"))?;
        gl.use_program(Some(program));
        gl.uniform_1_i32(gl.get_uniform_location(program, "tex").as_ref(), 0);
        let locs = ["src", "texels", "bounds"].map(|n| gl.get_uniform_location(program, n));
        let texture = || -> Result<glow::Texture, String> {
            let t = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(t));
            for p in [glow::TEXTURE_MIN_FILTER, glow::TEXTURE_MAG_FILTER] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, p, glow::LINEAR as i32);
            }
            for p in [glow::TEXTURE_WRAP_S, glow::TEXTURE_WRAP_T] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, p, glow::CLAMP_TO_EDGE as i32);
            }
            Ok(t)
        };
        let mut tables = Vec::new();
        for (unit, (name, width, numbers)) in (1..).zip(TABLES) {
            gl.uniform_1_i32(gl.get_uniform_location(program, name).as_ref(), unit);
            tables.push(texture()?);
            let data = glow::PixelUnpackData::Slice(Some(numbers));
            gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA16F as i32, width, ROWS, 0, glow::RGBA, glow::HALF_FLOAT, data);
        }
        let picture = texture()?;
        Ok(Self { program, locs, tables: [tables[0], tables[1]], picture, size: (0, 0), framebuffer: gl.create_framebuffer()? })
    }

    /// Draw the `src` part of `texture` (of `size` texels) into [`Ravu::picture`], at `to`
    /// pixels. It lies there upside down, as GL's framebuffers do. Leaves the window's
    /// framebuffer bound, and the first texture unit chosen.
    pub unsafe fn draw(&mut self, gl: &glow::Context, vao: glow::VertexArray, texture: glow::Texture, size: (u32, u32), src: Rect, to: (i32, i32)) -> Result<(), String> {
        gl.active_texture(glow::TEXTURE0);
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.framebuffer));
        if self.size != to {
            gl.bind_texture(glow::TEXTURE_2D, Some(self.picture));
            gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, to.0, to.1, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(self.picture), 0);
            self.size = to;
            if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
                gl.bind_framebuffer(glow::FRAMEBUFFER, None);
                self.size = (0, 0);
                return Err(format!("no picture of {}x{} to draw into", to.0, to.1));
            }
        }
        gl.use_program(Some(self.program));
        let (w, h) = (size.0 as f32, size.1 as f32);
        gl.uniform_4_f32(self.locs[0].as_ref(), src.x as f32 / w, src.y as f32 / h, src.width as f32 / w, src.height as f32 / h);
        gl.uniform_2_f32(self.locs[1].as_ref(), w, h);
        gl.uniform_4_f32(self.locs[2].as_ref(), src.x as f32, src.y as f32, (src.x + src.width - 1) as f32, (src.y + src.height - 1) as f32);
        for (unit, t) in (glow::TEXTURE1..).zip(self.tables) {
            gl.active_texture(unit);
            gl.bind_texture(glow::TEXTURE_2D, Some(t));
        }
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.viewport(0, 0, to.0, to.1);
        gl.bind_vertex_array(Some(vao));
        gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        Ok(())
    }

    pub unsafe fn destroy(&self, gl: &glow::Context) {
        gl.delete_program(self.program);
        self.tables.iter().chain([&self.picture]).for_each(|t| gl.delete_texture(*t));
        gl.delete_framebuffer(self.framebuffer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tables are whole: for each kind of edge and each of the 9 x 9 places between
    /// texels, the weights of the 36 texels about it (18 in the table, the others those of
    /// the place turned round) add up to one.
    #[test]
    fn the_tables_are_whole() {
        for (name, width, numbers) in TABLES {
            assert_eq!(numbers.len(), (width * ROWS * 4 * 2) as usize, "{name}");
        }
        let number = |i: usize| {
            let v = u16::from_le_bytes([TABLES[0].2[i * 2], TABLES[0].2[i * 2 + 1]]);
            let (exponent, rest) = (i32::from(v >> 10 & 31), f32::from(v & 1023));
            let size = if exponent == 0 { rest / 1024.0 * 2f32.powi(-14) } else { (1.0 + rest / 1024.0) * 2f32.powi(exponent - 15) };
            if v >> 15 == 1 { -size } else { size }
        };
        let half = |edge: usize, x: usize, y: usize| (0..18).map(|k| number(((edge * 9 + y) * 45 + k / 4 * 9 + x) * 4 + k % 4)).sum::<f32>();
        for edge in 0..288 {
            for (x, y) in (0..81).map(|i| (i % 9, i / 9)) {
                let sum = half(edge, x, y) + half(edge, 8 - x, 8 - y);
                assert!((sum - 1.0).abs() < 0.01, "edge {edge}, place {x},{y}: {sum}");
            }
        }
    }
}
