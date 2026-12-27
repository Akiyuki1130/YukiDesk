//! 在 native 目录运行 cargo run --example export_icon 以更新程序与安装包共用的图标。
#[allow(dead_code)]
#[path = "../src/draw.rs"]
mod draw;

use std::{error::Error, fs, path::Path};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};

const SIZES: &[usize] = &[16, 20, 24, 28, 32, 40, 48, 64, 96, 128, 256];

struct Cleanup(bool);
impl Drop for Cleanup {
    fn drop(&mut self) {
        draw::shutdown();
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let com_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
    let _cleanup = Cleanup(com_ok);
    let mut ico = vec![0, 0, 1, 0, SIZES.len() as u8, 0];
    let mut images = Vec::new();
    for &size in SIZES {
        let image = snow_dib(size)?;
        let offset = 6 + 16 * SIZES.len() + images.len();
        // ICO 中边长 256 用 0 表示。
        ico.extend([size as u8, size as u8, 0, 0, 1, 0, 32, 0]);
        ico.extend((image.len() as u32).to_le_bytes());
        ico.extend((offset as u32).to_le_bytes());
        images.extend(image);
    }
    ico.extend(images);
    fs::write(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../Assets/YukiDesk.ico"),
        ico,
    )?;
    Ok(())
}

fn snow_dib(size: usize) -> Result<Vec<u8>, Box<dyn Error>> {
    let n = size as i32;
    let canvas = draw::Canvas::new(n, n, 1.)?;
    let center = n as f32 / 2.;
    canvas.start();
    canvas.snow(center, center, center * 0.92, 0xffffff);
    canvas.end()?;

    // ICO 的 DIB 倒序存储彩色位图和一位透明蒙版，头部高度为两者之和，biSizeImage 置 0。
    let mut dib = Vec::new();
    for field in [40, n, 2 * n, 0x0020_0001, 0, 0, 0, 0, 0, 0] {
        dib.extend(field.to_le_bytes());
    }
    let stride = size.div_ceil(32) * 4;
    let mut mask = vec![0u8; stride * size];
    for (y, row) in canvas.dib.bytes().chunks_exact(4 * size).rev().enumerate() {
        for (x, pixel) in row.as_chunks::<4>().0.iter().enumerate() {
            // Direct2D 预乘颜色，单色图形只需取覆盖率，写入原始 RGB。
            let alpha = pixel[3];
            if alpha == 0 {
                mask[y * stride + x / 8] |= 0x80 >> (x % 8);
                dib.extend([0; 4]);
            } else {
                dib.extend([0xff, 0xc8, 0x78, alpha]);
            }
        }
    }
    dib.extend(mask);
    Ok(dib)
}
