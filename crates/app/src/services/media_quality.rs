use std::path::Path;

use image::RgbaImage;
use ssimulacra2::{ColorPrimaries, Rgb, TransferCharacteristic, compute_frame_ssimulacra2};

#[derive(Debug)]
pub struct Quality {
    pub score: f64,
    pub alpha_exact: bool,
}

fn composite(image: &RgbaImage, background: f32) -> anyhow::Result<Rgb> {
    let image = Rgb::new(
        image
            .pixels()
            .map(|pixel| {
                let rgba = pixel.0.map(|value| f32::from(value) / 255.0);
                [
                    rgba[0] * rgba[3] + background * (1.0 - rgba[3]),
                    rgba[1] * rgba[3] + background * (1.0 - rgba[3]),
                    rgba[2] * rgba[3] + background * (1.0 - rgba[3]),
                ]
            })
            .collect(),
        image.width() as usize,
        image.height() as usize,
        TransferCharacteristic::SRGB,
        ColorPrimaries::BT709,
    );
    image.map_err(|error| anyhow::anyhow!("Профиль RGB недоступен: {error:?}"))
}

pub fn compare(original: &Path, candidate: &Path) -> anyhow::Result<Quality> {
    let a = image::open(original)?.into_rgba8();
    let b = image::open(candidate)?.into_rgba8();
    anyhow::ensure!(a.dimensions() == b.dimensions(), "Размер кадра изменился");
    let alpha_exact = a.pixels().zip(b.pixels()).all(|(a, b)| a[3] == b[3]);
    if a == b {
        return Ok(Quality {
            score: 100.0,
            alpha_exact,
        });
    }
    if a.width() < 8 || a.height() < 8 {
        return Ok(Quality {
            score: 0.0,
            alpha_exact,
        });
    }
    let dark = compute_frame_ssimulacra2(composite(&a, 0.0)?, composite(&b, 0.0)?)?;
    let score = if a.pixels().any(|pixel| pixel[3] != 255) {
        dark.min(compute_frame_ssimulacra2(
            composite(&a, 1.0)?,
            composite(&b, 1.0)?,
        )?)
    } else {
        dark
    };
    Ok(Quality { score, alpha_exact })
}
