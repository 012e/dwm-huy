//! X11 visual pixel format encoding and hex color parsing.

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ImageOrder, VisualClass};
use x11rb::rust_connection::RustConnection;

/// Visual pixel encoding metadata queried from the X11 screen setup.
#[derive(Debug, Clone, Copy)]
pub(super) struct VisualFormat {
    pub(super) depth: u8,
    bits_per_pixel: u8,
    byte_order: ImageOrder,
    pub(super) is_true_color: bool,
    red_mask: u32,
    green_mask: u32,
    blue_mask: u32,
}

impl VisualFormat {
    pub(super) fn from_connection(conn: &RustConnection, screen_num: usize) -> Self {
        let setup = conn.setup();
        let screen = &setup.roots[screen_num];
        let depth = screen.root_depth;
        let bits_per_pixel = setup
            .pixmap_formats
            .iter()
            .find(|f| f.depth == depth)
            .map_or(32, |f| f.bits_per_pixel);

        let mut is_true_color = false;
        let mut red_mask = 0x00FF_0000;
        let mut green_mask = 0x0000_FF00;
        let mut blue_mask = 0x0000_00FF;

        'outer: for d in &screen.allowed_depths {
            if d.depth == depth {
                for v in &d.visuals {
                    if v.visual_id == screen.root_visual {
                        is_true_color =
                            matches!(v.class, VisualClass::TRUE_COLOR | VisualClass::DIRECT_COLOR);
                        red_mask = v.red_mask;
                        green_mask = v.green_mask;
                        blue_mask = v.blue_mask;
                        break 'outer;
                    }
                }
            }
        }

        Self {
            depth,
            bits_per_pixel,
            byte_order: setup.image_byte_order,
            is_true_color,
            red_mask,
            green_mask,
            blue_mask,
        }
    }

    #[inline]
    fn scale_channel(val: u8, mask: u32) -> u32 {
        if mask == 0 {
            return 0;
        }
        let shift = mask.trailing_zeros();
        let max_v = mask >> shift;
        let scaled = ((u32::from(val) * max_v + 127) / 255) & max_v;
        scaled << shift
    }

    #[inline]
    pub(super) fn encode_rgb(&self, r: u8, g: u8, b: u8) -> u32 {
        let mut px = Self::scale_channel(r, self.red_mask)
            | Self::scale_channel(g, self.green_mask)
            | Self::scale_channel(b, self.blue_mask);
        // Ensure opaque alpha channel for 32-bit/composited visuals.
        let rgb_masks = self.red_mask | self.green_mask | self.blue_mask;
        if (rgb_masks & 0xFF00_0000) == 0 && self.bits_per_pixel >= 24 {
            px |= 0xFF00_0000;
        }
        px
    }

    #[inline]
    pub(super) fn bytes_per_pixel(&self) -> usize {
        (usize::from(self.bits_per_pixel) / 8).max(1)
    }

    #[inline]
    pub(super) fn write_pixel(&self, dst: &mut [u8], pixel: u32) {
        match (self.bytes_per_pixel(), self.byte_order) {
            (4, ImageOrder::LSB_FIRST) => dst[..4].copy_from_slice(&pixel.to_le_bytes()),
            (4, _) => dst[..4].copy_from_slice(&pixel.to_be_bytes()),
            (3, ImageOrder::LSB_FIRST) => {
                let b = pixel.to_le_bytes();
                dst[..3].copy_from_slice(&b[..3]);
            }
            (3, _) => {
                let b = pixel.to_be_bytes();
                dst[..3].copy_from_slice(&b[1..4]);
            }
            (2, ImageOrder::LSB_FIRST) => dst[..2].copy_from_slice(&(pixel as u16).to_le_bytes()),
            (2, _) => dst[..2].copy_from_slice(&(pixel as u16).to_be_bytes()),
            (1, _) => dst[0] = pixel as u8,
            _ => dst[..4].copy_from_slice(&pixel.to_le_bytes()),
        }
    }
}

pub(super) fn parse_hex_color(s: &str) -> Option<(u8, u8, u8)> {
    let hex = s.strip_prefix('#')?;
    match hex.len() {
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some((r, g, b))
        }
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()?;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()?;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()?;
            Some((r * 17, g * 17, b * 17))
        }
        _ => None,
    }
}
