use anyhow::Result;
use sdl2::render::{Texture, WindowCanvas};

pub struct Renderer<'a> {
    canvas: WindowCanvas,
    texture: Texture<'a>,
    pub width: u32,
    pub height: u32,
}

impl<'a> Renderer<'a> {
    pub fn new(canvas: WindowCanvas, texture: Texture<'a>, width: u32, height: u32) -> Self {
        Self {
            canvas,
            texture,
            width,
            height,
        }
    }

    /// Updates the texture with raw YUV420P frame data and presents it.
    pub fn render_yuv_frame(&mut self, y_plane: &[u8], u_plane: &[u8], v_plane: &[u8]) -> Result<()> {
        self.texture
            .update_yuv(
                None,
                y_plane,
                self.width as usize,
                u_plane,
                (self.width / 2) as usize,
                v_plane,
                (self.width / 2) as usize,
            )
            .map_err(|e| anyhow::anyhow!(e))?;

        self.canvas.clear();
        self.canvas.copy(&self.texture, None, None).map_err(|e| anyhow::anyhow!(e))?;
        self.canvas.present();

        Ok(())
    }
}
